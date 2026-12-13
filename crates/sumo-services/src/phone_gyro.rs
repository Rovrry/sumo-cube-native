//! Local-network HTTPS/HTTP + WebSocket bridge and QR SVG generator for phone gyro streaming.
//!
//! Generates an ephemeral in-memory X.509 certificate via `rcgen` and serves an embedded mobile
//! HTML client using `axum` + `tokio-rustls` (`ring` crypto provider, zero `cmake` dependency),
//! with clean HTTP fallback and on-demand start/stop lifecycle.

use std::collections::HashSet;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use qrcode::render::svg::Color as QrSvgColor;
use qrcode::QrCode;
use rcgen::{CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sumo_core::legend::svg_sanitizer::sanitize_svg;
use sumo_core::{EulerYxz, Quat};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsAcceptor;

/// Maximum payload size accepted by `POST /api/gyro` and `/ws` frames (8 KiB).
pub const MAX_GYRO_PAYLOAD_BYTES: usize = 8 * 1024;

const DEG_THRESHOLD_RAD: f32 = std::f32::consts::TAU + 0.1;
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);

/// Errors returned by the LAN phone gyroscope server and QR code generator.
#[derive(Debug, Error)]
pub enum PhoneGyroError {
    #[error("绑定局域网监听端口失败：{0}")]
    BindFailed(#[from] std::io::Error),
    #[error("生成二维码失败：{0}")]
    QrGeneration(String),
    #[error("二维码 SVG 未通过安全校验")]
    QrSanitizationFailed,
    #[error("生成自签证书或 TLS 配置失败：{0}")]
    TlsSetup(String),
    #[error("局域网陀螺仪服务运行失败：{0}")]
    ServerFailed(String),
}

/// Transport protocol used by [`PhoneGyroServer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GyroProtocol {
    Https,
    Http,
}

impl GyroProtocol {
    /// Lowercase URL scheme (`"https"` or `"http"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Https => "https",
            Self::Http => "http",
        }
    }
}

impl fmt::Display for GyroProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Normalized orientation & optional turn sample received from a phone gyroscope client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhoneGyroPacket {
    pub alpha: f32,
    pub beta: f32,
    pub gamma: f32,
    pub quaternion: Quat,
    pub posture: EulerYxz,
    pub r#move: Option<String>,
    pub rtt_ms: Option<f64>,
    pub received_at_ms: u64,
}

/// Rolling RTT latency, consecutive-delta jitter, and sampling frequency metrics.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LatencyMetrics {
    pub current_ms: Option<f64>,
    pub avg_ms: Option<f64>,
    pub min_ms: Option<f64>,
    pub max_ms: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub sample_rate_hz: f64,
    pub sample_count: usize,
}

/// Live status snapshot of [`PhoneGyroServer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneGyroBridgeInfo {
    pub running: bool,
    pub protocol: GyroProtocol,
    pub port: u16,
    pub urls: Vec<String>,
    pub adb_command: String,
}

impl Default for PhoneGyroBridgeInfo {
    fn default() -> Self {
        Self {
            running: false,
            protocol: GyroProtocol::Https,
            port: 0,
            urls: Vec::new(),
            adb_command: String::new(),
        }
    }
}

#[derive(Clone)]
struct ServerAppState {
    tx: async_channel::Sender<PhoneGyroPacket>,
    html: Arc<str>,
    shutdown_rx: watch::Receiver<bool>,
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn round_tenths(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn json_opt_f32(map: &Map<String, Value>, key: &str) -> Result<Option<f32>, ()> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(num)) => {
            let v64 = num.as_f64().ok_or(())?;
            let v32 = v64 as f32;
            if v64.is_finite() && v32.is_finite() {
                Ok(Some(v32))
            } else {
                Err(())
            }
        }
        Some(_) => Err(()),
    }
}

fn json_opt_f64(map: &Map<String, Value>, key: &str) -> Option<f64> {
    match map.get(key) {
        Some(Value::Number(num)) => num.as_f64().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn json_opt_quat_array(map: &Map<String, Value>) -> Result<Option<Quat>, ()> {
    match map.get("quaternion") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) if arr.len() == 4 => {
            let mut vals = [0.0_f32; 4];
            for (idx, item) in arr.iter().enumerate() {
                let Some(num) = item.as_f64() else {
                    return Err(());
                };
                let f = num as f32;
                if !num.is_finite() || !f.is_finite() {
                    return Err(());
                }
                vals[idx] = f;
            }
            Ok(Some(
                Quat::new(vals[0], vals[1], vals[2], vals[3]).normalize(),
            ))
        }
        Some(_) => Err(()),
    }
}

fn parse_json_gyro(trimmed: &str, now_ms: u64) -> Option<PhoneGyroPacket> {
    let Value::Object(map) = serde_json::from_str::<Value>(trimmed).ok()? else {
        return None;
    };

    let opt_quat_arr = json_opt_quat_array(&map).ok()?;
    let opt_qw = json_opt_f32(&map, "qw").ok()?;
    let opt_qx = json_opt_f32(&map, "qx").ok()?;
    let opt_qy = json_opt_f32(&map, "qy").ok()?;
    let opt_qz = json_opt_f32(&map, "qz").ok()?;
    let opt_alpha = json_opt_f32(&map, "alpha").ok()?;
    let opt_beta = json_opt_f32(&map, "beta").ok()?;
    let opt_gamma = json_opt_f32(&map, "gamma").ok()?;
    let opt_yaw = json_opt_f32(&map, "yaw").ok()?;
    let opt_pitch = json_opt_f32(&map, "pitch").ok()?;
    let opt_roll = json_opt_f32(&map, "roll").ok()?;

    let (alpha, beta, gamma, quaternion, posture) = if let Some(q) = opt_quat_arr {
        let posture = q.to_euler_yxz();
        (
            opt_alpha.unwrap_or_else(|| posture.yaw.to_degrees()),
            opt_beta.unwrap_or_else(|| posture.pitch.to_degrees()),
            opt_gamma.unwrap_or_else(|| posture.roll.to_degrees()),
            q,
            posture,
        )
    } else if let (Some(qw), Some(qx), Some(qy), Some(qz)) = (opt_qw, opt_qx, opt_qy, opt_qz) {
        let q = Quat::new(qw, qx, qy, qz).normalize();
        let posture = q.to_euler_yxz();
        (
            opt_alpha.unwrap_or_else(|| posture.yaw.to_degrees()),
            opt_beta.unwrap_or_else(|| posture.pitch.to_degrees()),
            opt_gamma.unwrap_or_else(|| posture.roll.to_degrees()),
            q,
            posture,
        )
    } else if opt_qw.is_some() || opt_qx.is_some() || opt_qy.is_some() || opt_qz.is_some() {
        return None;
    } else if opt_alpha.is_some() || opt_beta.is_some() || opt_gamma.is_some() {
        let alpha = opt_alpha.unwrap_or(0.0);
        let beta = opt_beta.unwrap_or(45.0);
        let gamma = opt_gamma.unwrap_or(0.0);
        let q = Quat::from_device_orientation(alpha, beta, gamma);
        let posture = q.to_euler_yxz();
        (alpha, beta, gamma, q, posture)
    } else if opt_yaw.is_some() || opt_pitch.is_some() || opt_roll.is_some() {
        let y = opt_yaw.unwrap_or(0.0);
        let p = opt_pitch.unwrap_or(0.0);
        let r = opt_roll.unwrap_or(0.0);
        let is_deg = y.abs().max(p.abs()).max(r.abs()) > DEG_THRESHOLD_RAD;
        let (yaw, pitch, roll) = if is_deg {
            (y.to_radians(), p.to_radians(), r.to_radians())
        } else {
            (y, p, r)
        };
        let q = Quat::from_yaw_pitch_roll(yaw, pitch, roll);
        let posture = q.to_euler_yxz();
        (
            posture.yaw.to_degrees(),
            posture.pitch.to_degrees(),
            posture.roll.to_degrees(),
            q,
            posture,
        )
    } else {
        return None;
    };

    let rtt_ms = if let Some(rtt) = json_opt_f64(&map, "rttMs")
        .or_else(|| json_opt_f64(&map, "rtt_ms"))
        .filter(|v| *v >= 0.0)
    {
        Some(rtt)
    } else if let Some(ts) = json_opt_f64(&map, "ts") {
        let diff = (now_ms as f64) - ts;
        if (0.0..10_000.0).contains(&diff) {
            Some(round_tenths(diff))
        } else {
            None
        }
    } else {
        None
    };

    let r#move = match map.get("move") {
        Some(Value::String(s)) => {
            let m = s.trim();
            if m.is_empty() {
                None
            } else {
                Some(m.to_string())
            }
        }
        _ => None,
    };

    Some(PhoneGyroPacket {
        alpha,
        beta,
        gamma,
        quaternion,
        posture,
        r#move,
        rtt_ms,
        received_at_ms: now_ms,
    })
}

fn strip_axis_label(segment: &str) -> &str {
    if let Some((prefix, rest)) = segment.split_once(':') {
        if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_alphabetic()) {
            return rest;
        }
    }
    segment
}

fn build_euler_packet(raw: [f32; 3], now_ms: u64) -> PhoneGyroPacket {
    let is_deg = raw[0].abs().max(raw[1].abs()).max(raw[2].abs()) > DEG_THRESHOLD_RAD;
    let (yaw, pitch, roll) = if is_deg {
        (
            raw[0].to_radians(),
            raw[1].to_radians(),
            raw[2].to_radians(),
        )
    } else {
        (raw[0], raw[1], raw[2])
    };
    let quaternion = Quat::from_yaw_pitch_roll(yaw, pitch, roll);
    let posture = quaternion.to_euler_yxz();
    PhoneGyroPacket {
        alpha: posture.yaw.to_degrees(),
        beta: posture.pitch.to_degrees(),
        gamma: posture.roll.to_degrees(),
        quaternion,
        posture,
        r#move: None,
        rtt_ms: None,
        received_at_ms: now_ms,
    }
}

fn parse_csv_gyro(trimmed: &str, now_ms: u64) -> Option<PhoneGyroPacket> {
    let parts: Vec<&str> = trimmed
        .split(|c: char| c == ',' || c == ';' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 3 {
        return None;
    }

    let mut nums = [0.0_f32; 3];
    for (idx, part) in parts[..3].iter().enumerate() {
        let parsed: f32 = strip_axis_label(part).parse().ok()?;
        if !parsed.is_finite() {
            return None;
        }
        nums[idx] = parsed;
    }
    Some(build_euler_packet(nums, now_ms))
}

fn parse_binary_gyro(bytes: &[u8], now_ms: u64) -> Option<PhoneGyroPacket> {
    if bytes.len() == 12 {
        let mut vals = [0.0_f32; 3];
        let (chunks, rem) = bytes.as_chunks::<4>();
        if !rem.is_empty() {
            return None;
        }
        for (idx, chunk) in chunks.iter().enumerate() {
            let v = f32::from_le_bytes(*chunk);
            if !v.is_finite() {
                return None;
            }
            vals[idx] = v;
        }
        return Some(build_euler_packet(vals, now_ms));
    }

    if bytes.len() == 16 {
        let mut vals = [0.0_f32; 4];
        let (chunks, rem) = bytes.as_chunks::<4>();
        if !rem.is_empty() {
            return None;
        }
        for (idx, chunk) in chunks.iter().enumerate() {
            let v = f32::from_le_bytes(*chunk);
            if !v.is_finite() {
                return None;
            }
            vals[idx] = v;
        }
        let quaternion = Quat::new(vals[0], vals[1], vals[2], vals[3]).normalize();
        let posture = quaternion.to_euler_yxz();
        return Some(PhoneGyroPacket {
            alpha: posture.yaw.to_degrees(),
            beta: posture.pitch.to_degrees(),
            gamma: posture.roll.to_degrees(),
            quaternion,
            posture,
            r#move: None,
            rtt_ms: None,
            received_at_ms: now_ms,
        });
    }

    None
}

fn looks_like_text(trimmed: &str) -> bool {
    !trimmed.is_empty()
        && trimmed.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || c.is_ascii_whitespace()
                || matches!(c, ',' | ';' | '.' | ':' | '_' | '-' | '+')
        })
}

fn parse_phone_gyro_text(text: &str, now_ms: u64) -> Option<PhoneGyroPacket> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        return parse_json_gyro(trimmed, now_ms);
    }
    parse_csv_gyro(trimmed, now_ms)
}

/// Parses JSON, CSV, 12-byte `[yaw, pitch, roll]` LE float32, or 16-byte `[qw, qx, qy, qz]` LE
/// float32 phone gyroscope payloads into a normalized [`PhoneGyroPacket`].
pub fn parse_phone_gyro_payload(bytes: &[u8], now_ms: u64) -> Option<PhoneGyroPacket> {
    if bytes.is_empty() {
        return None;
    }

    if let Ok(text) = std::str::from_utf8(bytes) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(pkt) = parse_phone_gyro_text(trimmed, now_ms) {
            return Some(pkt);
        }
        if trimmed.starts_with('{') || looks_like_text(trimmed) {
            return None;
        }
    }

    if bytes.len() == 12 || bytes.len() == 16 {
        return parse_binary_gyro(bytes, now_ms);
    }

    None
}

/// Computes rolling RTT statistics, mean consecutive-delta jitter, and sampling rate (Hz).
pub fn compute_latency_metrics(
    latency_samples_ms: &[f64],
    packet_timestamps_ms: &[u64],
) -> LatencyMetrics {
    let valid_lat: Vec<f64> = latency_samples_ms
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .collect();

    let sample_rate_hz = if packet_timestamps_ms.len() >= 2 {
        let first = packet_timestamps_ms[0];
        let last = packet_timestamps_ms[packet_timestamps_ms.len() - 1];
        if last > first {
            let span_sec = (last - first) as f64 / 1000.0;
            round_tenths((packet_timestamps_ms.len() - 1) as f64 / span_sec)
        } else {
            0.0
        }
    } else {
        0.0
    };

    let Some(&last_lat) = valid_lat.last() else {
        return LatencyMetrics {
            current_ms: None,
            avg_ms: None,
            min_ms: None,
            max_ms: None,
            jitter_ms: None,
            sample_rate_hz,
            sample_count: packet_timestamps_ms.len(),
        };
    };

    let sum: f64 = valid_lat.iter().sum();
    let avg_raw = sum / valid_lat.len() as f64;
    let min_raw = valid_lat.iter().copied().fold(f64::INFINITY, f64::min);
    let max_raw = valid_lat.iter().copied().fold(f64::NEG_INFINITY, f64::max);

    let jitter_raw = if valid_lat.len() >= 2 {
        let diff_sum: f64 = valid_lat.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        diff_sum / (valid_lat.len() - 1) as f64
    } else {
        0.0
    };

    LatencyMetrics {
        current_ms: Some(round_tenths(last_lat)),
        avg_ms: Some(round_tenths(avg_raw)),
        min_ms: Some(round_tenths(min_raw)),
        max_ms: Some(round_tenths(max_raw)),
        jitter_ms: Some(round_tenths(jitter_raw)),
        sample_rate_hz,
        sample_count: valid_lat.len().max(packet_timestamps_ms.len()),
    }
}

/// Generates a clean, sanitized QR code SVG for the given URL or payload.
pub fn generate_qr_svg(content: &str) -> Result<String, PhoneGyroError> {
    if content.trim().is_empty() {
        return Err(PhoneGyroError::QrGeneration(
            "二维码内容不能为空".to_string(),
        ));
    }
    let code = QrCode::new(content.as_bytes())
        .map_err(|err| PhoneGyroError::QrGeneration(err.to_string()))?;
    let raw_svg = code
        .render::<QrSvgColor<'_>>()
        .min_dimensions(220, 220)
        .dark_color(QrSvgColor("#0f172a"))
        .light_color(QrSvgColor("#ffffff"))
        .build();
    sanitize_svg(&raw_svg).ok_or(PhoneGyroError::QrSanitizationFailed)
}

/// Discovers non-loopback local IPv4 addresses, prioritizing Wi-Fi, Ethernet, USB, and Bluetooth PAN.
pub fn list_local_ipv4_addresses() -> Vec<String> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };

    let mut prioritized = Vec::new();
    let mut others = Vec::new();

    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = iface.addr else {
            continue;
        };
        if v4.ip.is_loopback() || v4.ip.is_unspecified() {
            continue;
        }
        let name_lower = iface.name.to_ascii_lowercase();
        let ip_str = v4.ip.to_string();
        if ["bnep", "wl", "en", "eth", "usb"]
            .iter()
            .any(|prefix| name_lower.starts_with(prefix))
        {
            prioritized.push(ip_str);
        } else {
            others.push(ip_str);
        }
    }

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for ip in prioritized.into_iter().chain(others) {
        if seen.insert(ip.clone()) {
            out.push(ip);
        }
    }
    out
}

#[allow(deprecated)]
fn ring_crypto_provider() -> rustls::crypto::CryptoProvider {
    // Host has no `cmake`, so the pure-Rust/assembly `ring` provider is intentionally pinned.
    rustls::crypto::ring::default_provider()
}

fn build_tls_config(local_ips: &[String]) -> Result<Arc<rustls::ServerConfig>, PhoneGyroError> {
    let mut sans = Vec::with_capacity(2 + local_ips.len());
    let mut seen = HashSet::new();
    for entry in ["localhost", "127.0.0.1"]
        .into_iter()
        .chain(local_ips.iter().map(String::as_str))
    {
        if seen.insert(entry.to_string()) {
            sans.push(entry.to_string());
        }
    }

    let mut params =
        CertificateParams::new(sans).map_err(|e| PhoneGyroError::TlsSetup(e.to_string()))?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "sumo-local-gyro");
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

    let key_pair = KeyPair::generate().map_err(|e| PhoneGyroError::TlsSetup(e.to_string()))?;
    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| PhoneGyroError::TlsSetup(e.to_string()))?;

    let provider = ring_crypto_provider();
    let _ = provider.clone().install_default();

    let cert_der: CertificateDer<'static> = cert.into();
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pair.serialize_der()));

    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| PhoneGyroError::TlsSetup(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .map_err(|e| PhoneGyroError::TlsSetup(e.to_string()))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

fn render_mobile_client_html(protocol_label: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no" />
<title>素魔 手机陀螺仪与延迟测试端</title>
<style>
  * {{ box-sizing: border-box; }}
  body {{ margin: 0; font-family: system-ui, -apple-system, sans-serif; background: #0b1120; color: #f8fafc; padding: 16px; }}
  .card {{ background: #131c31; border: 1px solid #24324a; border-radius: 16px; padding: 16px; margin-bottom: 14px; }}
  h1 {{ font-size: 18px; margin: 0 0 6px; }}
  p {{ font-size: 12px; color: #94a3b8; margin: 0; line-height: 1.5; }}
  button {{ width: 100%; padding: 12px 14px; border-radius: 12px; border: 0; font-size: 14px; font-weight: 700; cursor: pointer; }}
  .primary {{ background: #2563eb; color: #fff; }}
  .danger {{ background: #dc2626; color: #fff; }}
  .grid {{ display: grid; grid-template-columns: repeat(3, 1fr); gap: 8px; margin-top: 12px; }}
  .stat {{ background: #0b1120; border: 1px solid #24324a; border-radius: 10px; padding: 10px; text-align: center; }}
  .stat .k {{ font-size: 11px; color: #94a3b8; }}
  .stat .v {{ font-family: ui-monospace, monospace; font-size: 16px; font-weight: 700; margin-top: 3px; color: #38bdf8; }}
  .moves {{ display: grid; grid-template-columns: repeat(6, 1fr); gap: 6px; margin-top: 10px; }}
  .moves button {{ padding: 10px 0; font-family: ui-monospace, monospace; font-size: 13px; background: #1b263d; color: #f8fafc; border: 1px solid #334155; }}
  .pad {{ margin-top: 10px; height: 120px; border-radius: 12px; background: #0b1120; border: 1px dashed #334155; display: flex; align-items: center; justify-content: center; color: #94a3b8; font-size: 12px; touch-action: none; user-select: none; }}
  .status {{ margin-top: 10px; font-size: 12px; color: #34d399; }}
</style>
</head>
<body>
  <div class="card">
    <h1>素魔 手机陀螺仪实测端</h1>
    <p>通道：{protocol_label} · 优先使用 WebSocket (/ws) 推帧并自动降级 HTTP POST (/api/gyro)。</p>
    <div style="margin-top:12px;display:flex;gap:8px;">
      <button id="btnStart" class="primary">开启手机陀螺仪同步</button>
      <button id="btnStop" class="danger" style="display:none;">停止同步</button>
    </div>
    <div id="status" class="status">准备就绪：请点击上方按钮授权陀螺仪</div>
    <div class="grid">
      <div class="stat"><div class="k">Yaw (Alpha)</div><div id="vAlpha" class="v">0°</div></div>
      <div class="stat"><div class="k">Pitch (Beta)</div><div id="vBeta" class="v">0°</div></div>
      <div class="stat"><div class="k">Roll (Gamma)</div><div id="vGamma" class="v">0°</div></div>
    </div>
    <div class="grid">
      <div class="stat"><div class="k">实时延迟</div><div id="vRtt" class="v">-- ms</div></div>
      <div class="stat"><div class="k">发送频率</div><div id="vHz" class="v">0 Hz</div></div>
      <div class="stat"><div class="k">已发包数</div><div id="vCnt" class="v">0</div></div>
    </div>
  </div>

  <div class="card">
    <p><strong style="color:#f8fafc">触控姿态垫</strong>（若浏览器未开放陀螺仪，可在此滑动直接测延迟与 3D 联动）</p>
    <div id="touchPad" class="pad">在此区域拖动手指模拟三轴倾斜</div>
    <div class="moves">
      <button data-mv="R">R</button><button data-mv="R'">R'</button>
      <button data-mv="U">U</button><button data-mv="U'">U'</button>
      <button data-mv="F">F</button><button data-mv="F'">F'</button>
    </div>
  </div>

<script>
(function(){{
  let running = false, seq = 0, sentInSec = 0, lastSec = performance.now(), inFlight = false, inFlightSince = 0;
  let lastAlpha = 0, lastBeta = 90, lastGamma = 0, lastSendMs = 0, latestRtt = 0;
  let touchQuat = [1, 0, 0, 0];
  let ws = null, wsReady = false, wsPending = [];

  const el = (id) => document.getElementById(id);
  const setStatus = (t, err) => {{ el('status').textContent = t; el('status').style.color = err ? '#f87171' : '#34d399'; }};

  function qMul(a, b) {{
    return [
      a[0]*b[0] - a[1]*b[1] - a[2]*b[2] - a[3]*b[3],
      a[0]*b[1] + a[1]*b[0] + a[2]*b[3] - a[3]*b[2],
      a[0]*b[2] - a[1]*b[3] + a[2]*b[0] + a[3]*b[1],
      a[0]*b[3] + a[1]*b[2] - a[2]*b[1] + a[3]*b[0]
    ];
  }}
  function qNorm(q) {{
    const l = Math.hypot(q[0], q[1], q[2], q[3]) || 1;
    return [q[0]/l, q[1]/l, q[2]/l, q[3]/l];
  }}
  function qAxis(ax, ay, az, ang) {{
    const h = ang * 0.5, s = Math.sin(h);
    return [Math.cos(h), ax*s, ay*s, az*s];
  }}
  const Q_STAGE = qAxis(1, 0, 0, -Math.PI / 2);
  function orientToStageQuat(aDeg, bDeg, gDeg) {{
    const d2r = Math.PI / 180;
    const qz = qAxis(0, 0, 1, aDeg * d2r);
    const qx = qAxis(1, 0, 0, bDeg * d2r);
    const qy = qAxis(0, 1, 0, gDeg * d2r);
    return qNorm(qMul(Q_STAGE, qMul(qz, qMul(qx, qy))));
  }}

  function recordAck(t0) {{
    latestRtt = Math.round((performance.now() - t0) * 10) / 10;
    sentInSec++;
    el('vRtt').textContent = latestRtt + ' ms';
    el('vCnt').textContent = String(seq);
    const nowDone = performance.now();
    if (nowDone - lastSec >= 1000) {{
      el('vHz').textContent = Math.round(sentInSec * 1000 / (nowDone - lastSec)) + ' Hz';
      sentInSec = 0;
      lastSec = nowDone;
    }}
  }}

  function ensureWebSocket() {{
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) return;
    try {{
      const proto = location.protocol === 'https:' ? 'wss://' : 'ws://';
      ws = new WebSocket(proto + location.host + '/ws');
      ws.onopen = () => {{ wsReady = true; wsPending = []; }};
      ws.onmessage = (ev) => {{
        const t0 = wsPending.shift();
        try {{
          const ack = JSON.parse(ev.data);
          if (ack && ack.ok && typeof t0 === 'number') recordAck(t0);
        }} catch (_e) {{
          if (typeof t0 === 'number') recordAck(t0);
        }}
      }};
      ws.onclose = () => {{ wsReady = false; wsPending = []; }};
      ws.onerror = () => {{ wsReady = false; }};
    }} catch (_e) {{
      wsReady = false;
    }}
  }}

  async function sendPacket(alpha, beta, gamma, move, quatOverride) {{
    const now = performance.now();
    const quaternion = quatOverride || orientToStageQuat(alpha, beta, gamma);
    const payload = JSON.stringify({{ alpha, beta, gamma, quaternion, move: move || undefined, rttMs: latestRtt || undefined, seq: ++seq }});

    if (wsReady && ws && ws.readyState === WebSocket.OPEN) {{
      try {{
        wsPending.push(now);
        if (wsPending.length > 32) wsPending.shift();
        ws.send(payload);
        return;
      }} catch (_e) {{
        wsReady = false;
      }}
    }}

    if (inFlight && !move && now - inFlightSince < 650) return;
    inFlight = true;
    inFlightSince = now;
    try {{
      const res = await fetch('/api/gyro', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: payload
      }});
      if (res.ok) recordAck(now);
    }} catch (_e) {{
      setStatus('连接中断，请确认手机与电脑处于同一局域网', true);
    }} finally {{
      inFlight = false;
    }}
  }}

  function onOrient(ev) {{
    if (!running) return;
    lastAlpha = typeof ev.alpha === 'number' && Number.isFinite(ev.alpha) ? ev.alpha : 0;
    lastBeta = typeof ev.beta === 'number' && Number.isFinite(ev.beta) ? ev.beta : 90;
    lastGamma = typeof ev.gamma === 'number' && Number.isFinite(ev.gamma) ? ev.gamma : 0;
    el('vAlpha').textContent = Math.round(lastAlpha) + '°';
    el('vBeta').textContent = Math.round(lastBeta) + '°';
    el('vGamma').textContent = Math.round(lastGamma) + '°';
    const now = performance.now();
    if (now - lastSendMs >= 25) {{
      lastSendMs = now;
      void sendPacket(lastAlpha, lastBeta, lastGamma);
    }}
  }}

  el('btnStart').onclick = async () => {{
    try {{
      if (typeof DeviceOrientationEvent !== 'undefined' && typeof DeviceOrientationEvent.requestPermission === 'function') {{
        const perm = await DeviceOrientationEvent.requestPermission();
        if (perm !== 'granted') {{ setStatus('未授予手机陀螺仪权限', true); return; }}
      }}
      ensureWebSocket();
      running = true;
      window.addEventListener('deviceorientation', onOrient, true);
      el('btnStart').style.display = 'none';
      el('btnStop').style.display = 'block';
      setStatus('同步中（四元数 360° 无死角）：任意 360° 翻转手机即可实时驱动 3D 魔方');
      void sendPacket(lastAlpha, lastBeta, lastGamma);
    }} catch (e) {{
      setStatus('无法启用陀螺仪（请确认使用 HTTPS 或 USB localhost 访问）：' + e, true);
    }}
  }};

  el('btnStop').onclick = () => {{
    running = false;
    window.removeEventListener('deviceorientation', onOrient, true);
    if (ws) {{ try {{ ws.close(); }} catch (_e) {{}} ws = null; wsReady = false; }}
    el('btnStart').style.display = 'block';
    el('btnStop').style.display = 'none';
    setStatus('已停止同步');
  }};

  const pad = el('touchPad');
  let dragging = false, lx = 0, ly = 0;
  pad.addEventListener('pointerdown', (e) => {{ ensureWebSocket(); dragging = true; lx = e.clientX; ly = e.clientY; pad.setPointerCapture(e.pointerId); }});
  pad.addEventListener('pointermove', (e) => {{
    if (!dragging) return;
    const dx = e.clientX - lx, dy = e.clientY - ly;
    lx = e.clientX; ly = e.clientY;
    const dq = qMul(qAxis(1, 0, 0, dy * 0.015), qAxis(0, 1, 0, dx * 0.015));
    touchQuat = qNorm(qMul(dq, touchQuat));
    lastAlpha = (lastAlpha + dx * 0.85) % 360;
    lastBeta = (lastBeta + dy * 0.85) % 360;
    el('vAlpha').textContent = Math.round(lastAlpha) + '°';
    el('vBeta').textContent = Math.round(lastBeta) + '°';
    el('vGamma').textContent = '360°';
    const now = performance.now();
    if (now - lastSendMs >= 25) {{ lastSendMs = now; void sendPacket(lastAlpha, lastBeta, lastGamma, undefined, touchQuat); }}
  }});
  pad.addEventListener('pointerup', () => {{ dragging = false; }});

  document.querySelectorAll('.moves button').forEach((btn) => {{
    btn.onclick = () => {{ ensureWebSocket(); void sendPacket(lastAlpha, lastBeta, lastGamma, btn.getAttribute('data-mv')); }};
  }});
}})();
</script>
</body>
</html>"#
    )
}

async fn handle_index(State(state): State<ServerAppState>) -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Html(state.html.to_string()),
    )
}

async fn handle_gyro_post(
    State(state): State<ServerAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if body.len() > MAX_GYRO_PAYLOAD_BYTES {
        return (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({ "ok": false }))).into_response();
    }

    let now_ms = current_unix_ms();
    let is_declared_text = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            let ct_lower = ct.to_ascii_lowercase();
            ct_lower.starts_with("application/json") || ct_lower.starts_with("text/")
        });

    let packet = if is_declared_text {
        std::str::from_utf8(&body)
            .ok()
            .and_then(|text| parse_phone_gyro_text(text, now_ms))
    } else {
        parse_phone_gyro_payload(&body, now_ms)
    };

    let Some(packet) = packet else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false }))).into_response();
    };

    if state.tx.send(packet).await.is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false })),
        )
            .into_response();
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "serverTs": now_ms })),
    )
        .into_response()
}

async fn handle_ws_upgrade(ws: WebSocketUpgrade, State(state): State<ServerAppState>) -> Response {
    ws.max_message_size(MAX_GYRO_PAYLOAD_BYTES)
        .max_frame_size(MAX_GYRO_PAYLOAD_BYTES)
        .on_upgrade(move |socket| handle_ws_socket(socket, state))
}

async fn handle_ws_socket(mut socket: WebSocket, mut state: ServerAppState) {
    loop {
        let maybe_msg = tokio::select! {
            biased;
            _ = state.shutdown_rx.changed() => {
                let _ = socket.send(Message::Close(None)).await;
                break;
            }
            msg = socket.recv() => msg,
        };

        let Some(Ok(msg)) = maybe_msg else {
            break;
        };

        let now_ms = current_unix_ms();
        let packet = match msg {
            Message::Text(text) => {
                if text.len() > MAX_GYRO_PAYLOAD_BYTES {
                    let _ = socket
                        .send(Message::Text(json!({ "ok": false }).to_string().into()))
                        .await;
                    continue;
                }
                parse_phone_gyro_text(text.as_str(), now_ms)
            }
            Message::Binary(bin) => {
                if bin.len() > MAX_GYRO_PAYLOAD_BYTES {
                    let _ = socket
                        .send(Message::Text(json!({ "ok": false }).to_string().into()))
                        .await;
                    continue;
                }
                parse_phone_gyro_payload(&bin, now_ms)
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Close(_) => break,
        };

        let Some(packet) = packet else {
            let _ = socket
                .send(Message::Text(json!({ "ok": false }).to_string().into()))
                .await;
            continue;
        };

        if state.tx.send(packet).await.is_err() {
            break;
        }

        let reply = json!({ "ok": true, "serverTs": now_ms }).to_string();
        if socket.send(Message::Text(reply.into())).await.is_err() {
            break;
        }
    }
}

fn build_router(state: ServerAppState) -> Router {
    Router::new()
        .route("/", get(handle_index))
        .route("/ws", get(handle_ws_upgrade))
        .route(
            "/api/gyro",
            post(handle_gyro_post).layer(DefaultBodyLimit::max(MAX_GYRO_PAYLOAD_BYTES)),
        )
        .with_state(state)
}

async fn serve_http_connection<IO>(io: IO, app: Router, mut shutdown_rx: watch::Receiver<bool>)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = TowerToHyperService::new(app);
    let builder = hyper::server::conn::http1::Builder::new();
    let conn = builder
        .serve_connection(TokioIo::new(io), service)
        .with_upgrades();
    tokio::pin!(conn);

    tokio::select! {
        _ = conn.as_mut() => {}
        _ = shutdown_rx.changed() => {
            conn.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(Duration::from_millis(200), conn).await;
        }
    }
}

async fn run_accept_loop(
    listener: TcpListener,
    tls_acceptor: Option<TlsAcceptor>,
    app: Router,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut connections = JoinSet::new();

    loop {
        while connections.try_join_next().is_some() {}

        tokio::select! {
            biased;
            _ = shutdown_rx.changed() => {
                break;
            }
            accept_res = listener.accept() => {
                let Ok((stream, _peer)) = accept_res else {
                    continue;
                };
                let _ = stream.set_nodelay(true);
                let app_clone = app.clone();
                let tls_clone = tls_acceptor.clone();
                let conn_shutdown = shutdown_rx.clone();

                connections.spawn(async move {
                    if let Some(acceptor) = tls_clone {
                        let Ok(Ok(tls_stream)) = tokio::time::timeout(
                            TLS_HANDSHAKE_TIMEOUT,
                            acceptor.accept(stream),
                        )
                        .await
                        else {
                            return;
                        };
                        serve_http_connection(tls_stream, app_clone, conn_shutdown).await;
                    } else {
                        serve_http_connection(stream, app_clone, conn_shutdown).await;
                    }
                });
            }
        }
    }

    drop(listener);
    let _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    connections.abort_all();
    while connections.join_next().await.is_some() {}
}

/// On-demand LAN HTTPS/HTTP + WebSocket server for streaming mobile gyroscope frames.
pub struct PhoneGyroServer {
    info: PhoneGyroBridgeInfo,
    shutdown_tx: Option<watch::Sender<bool>>,
    server_task: Option<JoinHandle<()>>,
}

impl Default for PhoneGyroServer {
    fn default() -> Self {
        Self::new()
    }
}

impl PhoneGyroServer {
    /// Creates a stopped [`PhoneGyroServer`] instance without spawning background tasks.
    pub fn new() -> Self {
        Self {
            info: PhoneGyroBridgeInfo::default(),
            shutdown_tx: None,
            server_task: None,
        }
    }

    /// Returns the latest server status snapshot.
    pub fn info(&self) -> PhoneGyroBridgeInfo {
        self.info.clone()
    }

    /// Starts the LAN server with an ephemeral in-memory self-signed TLS certificate (`https://`),
    /// gracefully falling back to plain HTTP if TLS initialization fails.
    pub async fn start(
        &mut self,
        tx: async_channel::Sender<PhoneGyroPacket>,
    ) -> Result<PhoneGyroBridgeInfo, PhoneGyroError> {
        self.start_internal(tx, true).await
    }

    /// Starts a loopback-only plain HTTP server for deterministic automated testing.
    pub async fn start_http_for_test(
        &mut self,
        tx: async_channel::Sender<PhoneGyroPacket>,
    ) -> Result<PhoneGyroBridgeInfo, PhoneGyroError> {
        self.start_internal(tx, false).await
    }

    async fn start_internal(
        &mut self,
        tx: async_channel::Sender<PhoneGyroPacket>,
        enable_tls_and_lan: bool,
    ) -> Result<PhoneGyroBridgeInfo, PhoneGyroError> {
        if self.info.running
            && self
                .server_task
                .as_ref()
                .is_some_and(|handle| !handle.is_finished())
        {
            return Ok(self.info.clone());
        }
        if self.server_task.is_some() {
            self.stop().await;
        }

        let ips = if enable_tls_and_lan {
            list_local_ipv4_addresses()
        } else {
            Vec::new()
        };

        let (protocol, tls_acceptor) = if enable_tls_and_lan {
            match build_tls_config(&ips) {
                Ok(cfg) => (GyroProtocol::Https, Some(TlsAcceptor::from(cfg))),
                Err(_) => (GyroProtocol::Http, None),
            }
        } else {
            (GyroProtocol::Http, None)
        };

        let bind_addr: SocketAddr = if enable_tls_and_lan {
            ([0, 0, 0, 0], 0).into()
        } else {
            ([127, 0, 0, 1], 0).into()
        };
        let listener = TcpListener::bind(bind_addr).await?;
        let port = listener.local_addr()?.port();

        let scheme = protocol.as_str();
        let mut urls: Vec<String> = ips
            .iter()
            .map(|ip| format!("{scheme}://{ip}:{port}"))
            .collect();
        if urls.is_empty() {
            urls.push(format!("{scheme}://127.0.0.1:{port}"));
        }

        let protocol_label = match protocol {
            GyroProtocol::Https => "本地 HTTPS（支持手机真机陀螺仪）",
            GyroProtocol::Http => "本地 HTTP",
        };
        let html: Arc<str> = Arc::from(render_mobile_client_html(protocol_label));

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let state = ServerAppState {
            tx,
            html,
            shutdown_rx: shutdown_rx.clone(),
        };
        let app = build_router(state);

        let handle = tokio::spawn(run_accept_loop(listener, tls_acceptor, app, shutdown_rx));

        self.info = PhoneGyroBridgeInfo {
            running: true,
            protocol,
            port,
            urls,
            adb_command: format!("adb reverse tcp:{port} tcp:{port}"),
        };
        self.shutdown_tx = Some(shutdown_tx);
        self.server_task = Some(handle);
        Ok(self.info.clone())
    }

    /// Gracefully stops the listener and all active connections, freeing the bound port.
    pub async fn stop(&mut self) -> PhoneGyroBridgeInfo {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = self.server_task.take() {
            let _ = handle.await;
        }
        self.info = PhoneGyroBridgeInfo::default();
        self.info.clone()
    }
}

impl Drop for PhoneGyroServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = self.server_task.take() {
            handle.abort();
        }
    }
}
