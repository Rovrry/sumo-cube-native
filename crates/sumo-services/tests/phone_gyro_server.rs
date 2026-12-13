use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sumo_core::legend::svg_sanitizer::sanitize_svg;
use sumo_core::Quat;
use sumo_services::phone_gyro::{
    compute_latency_metrics, generate_qr_svg, list_local_ipv4_addresses, parse_phone_gyro_payload,
    GyroProtocol, PhoneGyroPacket, PhoneGyroServer,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[derive(Debug)]
struct CaptureServerCertVerifier {
    captured_der: Arc<Mutex<Option<Vec<u8>>>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for CaptureServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Ok(mut guard) = self.captured_der.lock() {
            *guard = Some(end_entity.as_ref().to_vec());
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

async fn send_raw_http_request<S>(
    mut stream: S,
    method: &str,
    path: &str,
    host: &str,
    content_type: Option<&str>,
    body: &[u8],
) -> std::io::Result<(u16, String)>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(ct) = content_type {
        req.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    req.push_str("\r\n");

    stream.write_all(req.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, resp_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    Ok((status, resp_body.to_string()))
}

fn assert_unit_finite_quat(q: Quat) {
    assert!(q.is_finite(), "quaternion must be finite: {q:?}");
    let norm = (q.w * q.w + q.x * q.x + q.y * q.y + q.z * q.z).sqrt();
    assert!(
        (norm - 1.0).abs() < 1e-4,
        "quaternion norm must be ~1.0, got {norm} ({q:?})"
    );
}

#[test]
fn test_parse_phone_gyro_json_csv_and_binary_formats() {
    let now_ms = 1_700_000_000_000;

    // 1. JSON with explicit quaternion array, alpha/beta/gamma, move and rttMs
    let json_quat = br#"{"alpha":30,"beta":45,"gamma":-10,"quaternion":[2.0,0.0,0.0,0.0],"move":" R' ","rttMs":12.5}"#;
    let pkt = parse_phone_gyro_payload(json_quat, now_ms).expect("JSON quaternion should parse");
    assert_unit_finite_quat(pkt.quaternion);
    assert!((pkt.quaternion.w - 1.0).abs() < 1e-5);
    assert!((pkt.alpha - 30.0).abs() < 1e-5);
    assert!((pkt.beta - 45.0).abs() < 1e-5);
    assert!((pkt.gamma + 10.0).abs() < 1e-5);
    assert_eq!(pkt.r#move.as_deref(), Some("R'"));
    assert_eq!(pkt.rtt_ms, Some(12.5));
    assert_eq!(pkt.received_at_ms, now_ms);

    // 2. JSON with qw/qx/qy/qz and sender timestamp ts
    let json_q_fields = br#"{"qw":0.5,"qx":0.5,"qy":-0.5,"qz":0.5,"ts":1699999999982}"#;
    let pkt_qf = parse_phone_gyro_payload(json_q_fields, now_ms).expect("qw/qx/qy/qz should parse");
    assert_unit_finite_quat(pkt_qf.quaternion);
    assert_eq!(pkt_qf.rtt_ms, Some(18.0));

    // 3. JSON with alpha/beta/gamma DeviceOrientation (0, 90, 0 -> stage identity)
    let json_orient = br#"{"alpha":0,"beta":90,"gamma":0}"#;
    let pkt_orient =
        parse_phone_gyro_payload(json_orient, now_ms).expect("alpha/beta/gamma should parse");
    assert_unit_finite_quat(pkt_orient.quaternion);
    assert!(pkt_orient.quaternion.angle_between(Quat::IDENTITY) < 1e-4);
    assert!(pkt_orient.posture.yaw.abs() < 1e-4);
    assert!(pkt_orient.posture.pitch.abs() < 1e-4);
    assert!(pkt_orient.posture.roll.abs() < 1e-4);

    // 4. CSV degree auto-detection vs radian detection
    let csv_deg = b"Y:90,P:0,R:0";
    let pkt_csv_deg = parse_phone_gyro_payload(csv_deg, now_ms).expect("CSV degrees should parse");
    assert_unit_finite_quat(pkt_csv_deg.quaternion);
    assert!((pkt_csv_deg.posture.yaw - std::f32::consts::FRAC_PI_2).abs() < 1e-4);

    let csv_rad = b"0.5, -0.25, 0.1";
    let pkt_csv_rad = parse_phone_gyro_payload(csv_rad, now_ms).expect("CSV radians should parse");
    assert_unit_finite_quat(pkt_csv_rad.quaternion);
    assert!((pkt_csv_rad.posture.yaw - 0.5).abs() < 1e-4);
    assert!((pkt_csv_rad.posture.pitch + 0.25).abs() < 1e-4);

    // 5. Binary 12-byte LE float32 [yaw, pitch, roll] (degrees auto-detected)
    let mut bin12 = Vec::with_capacity(12);
    for v in [90.0_f32, 0.0_f32, 0.0_f32] {
        bin12.extend_from_slice(&v.to_le_bytes());
    }
    let pkt_bin12 = parse_phone_gyro_payload(&bin12, now_ms).expect("12-byte LE should parse");
    assert_unit_finite_quat(pkt_bin12.quaternion);
    assert!((pkt_bin12.posture.yaw - std::f32::consts::FRAC_PI_2).abs() < 1e-4);

    // 6. Binary 16-byte LE float32 [qw, qx, qy, qz] (includes 0.7f32 whose first byte is ASCII '3')
    let mut bin16 = Vec::with_capacity(16);
    for v in [0.7_f32, 0.0_f32, 0.7_f32, 0.0_f32] {
        bin16.extend_from_slice(&v.to_le_bytes());
    }
    let pkt_bin16 = parse_phone_gyro_payload(&bin16, now_ms).expect("16-byte LE should parse");
    assert_unit_finite_quat(pkt_bin16.quaternion);

    // Zero quaternion normalizes safely to finite unit identity
    let zero_bin16 = [0u8; 16];
    let pkt_zero = parse_phone_gyro_payload(&zero_bin16, now_ms).expect("zero quat normalizes");
    assert_unit_finite_quat(pkt_zero.quaternion);
    assert_eq!(pkt_zero.quaternion, Quat::IDENTITY);

    // 7. Out-of-range angles in CSV and JSON yaw/pitch/roll produce canonically bounded Euler posture
    let pkt_large_csv =
        parse_phone_gyro_payload(b"10000, -10000, 10000", now_ms).expect("large CSV should parse");
    assert_unit_finite_quat(pkt_large_csv.quaternion);
    assert!(pkt_large_csv.posture.yaw.abs() <= std::f32::consts::PI + 1e-5);
    assert!(pkt_large_csv.posture.pitch.abs() <= std::f32::consts::FRAC_PI_2 + 1e-5);
    assert!(pkt_large_csv.posture.roll.abs() <= std::f32::consts::PI + 1e-5);

    let pkt_large_json =
        parse_phone_gyro_payload(br#"{"yaw":10000,"pitch":-10000,"roll":10000}"#, now_ms)
            .expect("large JSON yaw/pitch/roll should parse");
    assert_unit_finite_quat(pkt_large_json.quaternion);
    assert!(pkt_large_json.posture.yaw.abs() <= std::f32::consts::PI + 1e-5);
    assert!(pkt_large_json.posture.pitch.abs() <= std::f32::consts::FRAC_PI_2 + 1e-5);
    assert!(pkt_large_json.posture.roll.abs() <= std::f32::consts::PI + 1e-5);

    // 8. Malformed / NaN / invalid UTF-8 / empty slices / 12 & 16-byte text safely return None
    assert!(parse_phone_gyro_payload(b"", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"\xff\xfe\xfd", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"10,NaN,30", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"100,NaN,3000", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"10 NaN 30   ", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"10 NaN 30 40    ", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"invalid_gyro", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"invalid_gyro_16b", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"123456789012", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"1234567890123456", now_ms).is_none());
    assert!(parse_phone_gyro_payload(b"10,inf,30", now_ms).is_none());
    assert!(parse_phone_gyro_payload(br#"{"alpha":"NaN","beta":0,"gamma":0}"#, now_ms).is_none());
    assert!(parse_phone_gyro_payload(br#"{"alpha":1e100,"beta":0,"gamma":0}"#, now_ms).is_none());
    assert!(parse_phone_gyro_payload(br#"{"move":"R"}"#, now_ms).is_none());

    let mut nan_bin12 = Vec::with_capacity(12);
    for v in [f32::NAN, 0.0_f32, 0.0_f32] {
        nan_bin12.extend_from_slice(&v.to_le_bytes());
    }
    assert!(parse_phone_gyro_payload(&nan_bin12, now_ms).is_none());

    let mut nan_bin16 = Vec::with_capacity(16);
    for v in [1.0_f32, f32::INFINITY, 0.0_f32, 0.0_f32] {
        nan_bin16.extend_from_slice(&v.to_le_bytes());
    }
    assert!(parse_phone_gyro_payload(&nan_bin16, now_ms).is_none());
}

#[test]
fn test_compute_latency_metrics_and_jitter() {
    let empty = compute_latency_metrics(&[], &[]);
    assert_eq!(empty.current_ms, None);
    assert_eq!(empty.avg_ms, None);
    assert_eq!(empty.min_ms, None);
    assert_eq!(empty.max_ms, None);
    assert_eq!(empty.jitter_ms, None);
    assert_eq!(empty.sample_rate_hz, 0.0);
    assert_eq!(empty.sample_count, 0);

    // Filter out negative values and NaN/Infinity; keep [10.0, 20.0, 14.0]
    let latencies = [-5.0, f64::NAN, 10.0, 20.0, f64::INFINITY, 14.0];
    let timestamps = [1000, 1020, 1040, 1060, 1080]; // 4 intervals over 80 ms => 50.0 Hz
    let metrics = compute_latency_metrics(&latencies, &timestamps);

    assert_eq!(metrics.current_ms, Some(14.0));
    assert_eq!(metrics.avg_ms, Some(14.7));
    assert_eq!(metrics.min_ms, Some(10.0));
    assert_eq!(metrics.max_ms, Some(20.0));
    // Consecutive deltas: |20 - 10| = 10, |14 - 20| = 6 -> mean = 8.0
    assert_eq!(metrics.jitter_ms, Some(8.0));
    assert_eq!(metrics.sample_rate_hz, 50.0);
    assert_eq!(metrics.sample_count, 5);

    // Non-increasing timestamps should not divide by zero
    let zero_span = compute_latency_metrics(&[12.0], &[500, 500]);
    assert_eq!(zero_span.sample_rate_hz, 0.0);
    assert_eq!(zero_span.jitter_ms, Some(0.0));
}

#[test]
fn test_generate_qr_svg_passes_sanitizer() {
    let svg = generate_qr_svg("https://192.168.1.10:43210").expect("QR SVG should generate");
    assert!(svg.contains("<svg"), "expected <svg root tag");
    assert!(
        svg.contains("<rect") || svg.contains("<path"),
        "expected <rect or <path QR geometry"
    );
    let sanitized = sanitize_svg(&svg).expect("QR SVG must pass sumo-core sanitize_svg");
    assert!(sanitized.contains("<svg"));
    assert_eq!(sanitized, svg);
    assert!(generate_qr_svg("").is_err());
}

#[tokio::test]
async fn test_phone_gyro_server_start_post_ws_and_stop_lifecycle() {
    for ip in list_local_ipv4_addresses() {
        let parsed: Ipv4Addr = ip
            .parse()
            .expect("list_local_ipv4_addresses must emit valid IPv4 strings");
        assert!(!parsed.is_loopback(), "loopback IP should be excluded");
    }

    // Part A: HTTP lifecycle, GET /, POST /api/gyro, WebSocket /ws, stop & restart
    let (tx, rx) = async_channel::unbounded::<PhoneGyroPacket>();
    let mut server = PhoneGyroServer::new();
    assert!(!server.info().running);
    assert_eq!(server.info().port, 0);

    let info = server
        .start_http_for_test(tx.clone())
        .await
        .expect("HTTP test server should start");
    assert!(info.running);
    assert_eq!(info.protocol, GyroProtocol::Http);
    assert!(info.port > 0);
    assert!(!info.urls.is_empty());
    assert_eq!(
        info.adb_command,
        format!("adb reverse tcp:{} tcp:{}", info.port, info.port)
    );

    let addr: SocketAddr = format!("127.0.0.1:{}", info.port).parse().unwrap();
    let host_header = format!("127.0.0.1:{}", info.port);

    // GET /
    let stream = TcpStream::connect(addr).await.unwrap();
    let (status, html) = send_raw_http_request(stream, "GET", "/", &host_header, None, &[])
        .await
        .unwrap();
    assert_eq!(status, 200);
    assert!(
        html.contains("素魔"),
        "mobile client HTML must mention 素魔"
    );
    assert!(html.contains("/ws"), "mobile client HTML must support /ws");
    assert!(
        html.contains("/api/gyro"),
        "mobile client HTML must support /api/gyro fallback"
    );

    // POST /api/gyro
    let post_body =
        br#"{"alpha":10,"beta":90,"gamma":0,"quaternion":[0.5,0.5,0.5,0.5],"move":"R","rttMs":9.2}"#;
    let stream = TcpStream::connect(addr).await.unwrap();
    let (status, resp_body) = send_raw_http_request(
        stream,
        "POST",
        "/api/gyro",
        &host_header,
        Some("application/json"),
        post_body,
    )
    .await
    .unwrap();
    assert_eq!(status, 200);
    let resp_json: serde_json::Value = serde_json::from_str(&resp_body).unwrap();
    assert_eq!(resp_json["ok"], serde_json::json!(true));
    assert!(resp_json["serverTs"].as_u64().is_some());

    let pkt = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("POST packet timed out")
        .expect("channel open");
    assert_unit_finite_quat(pkt.quaternion);
    assert_eq!(pkt.r#move.as_deref(), Some("R"));
    assert_eq!(pkt.rtt_ms, Some(9.2));

    // Malformed 12-byte text POST with text/plain Content-Type must return 400 (no binary fallthrough)
    let stream = TcpStream::connect(addr).await.unwrap();
    let (bad_post_status, _) = send_raw_http_request(
        stream,
        "POST",
        "/api/gyro",
        &host_header,
        Some("text/plain"),
        b"hello world!",
    )
    .await
    .unwrap();
    assert_eq!(bad_post_status, 400);
    assert!(rx.try_recv().is_err());

    // Oversized POST body (> 8 KiB) must be rejected cleanly
    let huge_body = vec![b'a'; 9 * 1024];
    let stream = TcpStream::connect(addr).await.unwrap();
    let (status, _) = send_raw_http_request(
        stream,
        "POST",
        "/api/gyro",
        &host_header,
        Some("application/json"),
        &huge_body,
    )
    .await
    .unwrap();
    assert!(
        status == 413 || status == 400,
        "expected 413/400 for >8 KiB body, got {status}"
    );

    // WebSocket /ws (text JSON + binary 16-byte LE)
    let ws_stream = TcpStream::connect(addr).await.unwrap();
    let ws_url = format!("ws://127.0.0.1:{}/ws", info.port);
    let (mut ws, _) = tokio_tungstenite::client_async(ws_url, ws_stream)
        .await
        .expect("WebSocket handshake should succeed");

    ws.send(WsMessage::Text(
        r#"{"alpha":0,"beta":90,"gamma":0,"move":"U'"}"#.into(),
    ))
    .await
    .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .expect("WS reply timeout")
        .expect("WS stream open")
        .expect("WS frame ok");
    let reply_text = reply.into_text().expect("WS reply should be text");
    let reply_json: serde_json::Value = serde_json::from_str(&reply_text).unwrap();
    assert_eq!(reply_json["ok"], serde_json::json!(true));
    assert!(reply_json["serverTs"].as_u64().is_some());

    let ws_pkt = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("WS packet timed out")
        .expect("channel open");
    assert_eq!(ws_pkt.r#move.as_deref(), Some("U'"));
    assert_unit_finite_quat(ws_pkt.quaternion);

    let mut bin16 = Vec::with_capacity(16);
    for v in [1.0_f32, 0.0_f32, 0.0_f32, 0.0_f32] {
        bin16.extend_from_slice(&v.to_le_bytes());
    }
    ws.send(WsMessage::Binary(bin16.into())).await.unwrap();
    let bin_reply = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let bin_reply_json: serde_json::Value =
        serde_json::from_str(bin_reply.to_text().unwrap()).unwrap();
    assert_eq!(bin_reply_json["ok"], serde_json::json!(true));

    let ws_bin_pkt = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ws_bin_pkt.quaternion, Quat::IDENTITY);

    // Malformed 12-byte text frame on WebSocket /ws must return {ok:false} and never fall through to binary
    ws.send(WsMessage::Text("123456789012".into()))
        .await
        .unwrap();
    let bad_ws_reply = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let bad_ws_json: serde_json::Value =
        serde_json::from_str(bad_ws_reply.to_text().unwrap()).unwrap();
    assert_eq!(bad_ws_json["ok"], serde_json::json!(false));
    assert!(rx.try_recv().is_err());

    // Idempotent start returns existing bridge info without rebinding
    let info_again = server.start_http_for_test(tx.clone()).await.unwrap();
    assert_eq!(info_again.port, info.port);

    // Stop server while WebSocket client is still open -> closes cleanly & frees port
    let stopped_info = server.stop().await;
    assert!(!stopped_info.running);
    assert_eq!(stopped_info.port, 0);
    assert!(stopped_info.urls.is_empty());
    let ws_after_stop = tokio::time::timeout(Duration::from_secs(1), ws.next()).await;
    assert!(ws_after_stop.is_ok());
    drop(ws);
    assert!(TcpStream::connect(addr).await.is_err());

    // Restart server on the same instance
    let restarted = server
        .start_http_for_test(tx)
        .await
        .expect("server should restart cleanly after stop");
    assert!(restarted.running);
    assert!(restarted.port > 0);
    let restart_addr: SocketAddr = format!("127.0.0.1:{}", restarted.port).parse().unwrap();
    let stream = TcpStream::connect(restart_addr).await.unwrap();
    let (status, html2) = send_raw_http_request(
        stream,
        "GET",
        "/",
        &format!("127.0.0.1:{}", restarted.port),
        None,
        &[],
    )
    .await
    .unwrap();
    assert_eq!(status, 200);
    assert!(html2.contains("素魔"));
    server.stop().await;

    // Part B: Pure-Rust rcgen + tokio-rustls HTTPS startup and TLS handshake
    let (tls_tx, tls_rx) = async_channel::unbounded::<PhoneGyroPacket>();
    let mut tls_server = PhoneGyroServer::new();
    let https_info = tls_server
        .start(tls_tx)
        .await
        .expect("HTTPS server should start");
    assert!(https_info.running);
    assert_eq!(https_info.protocol, GyroProtocol::Https);
    assert!(https_info.port > 0);
    assert!(
        https_info.urls.iter().all(|u| u.starts_with("https://")),
        "expected https:// URLs, got {:?}",
        https_info.urls
    );

    #[allow(deprecated)]
    let ring_provider = Arc::new(rustls::crypto::ring::default_provider());
    let _ = ring_provider.as_ref().clone().install_default();
    let captured_cert = Arc::new(Mutex::new(None));
    let verifier = Arc::new(CaptureServerCertVerifier {
        captured_der: captured_cert.clone(),
        provider: ring_provider.clone(),
    });
    let client_cfg = rustls::ClientConfig::builder_with_provider(ring_provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(client_cfg));
    let tls_addr: SocketAddr = format!("127.0.0.1:{}", https_info.port).parse().unwrap();
    let tcp = TcpStream::connect(tls_addr).await.unwrap();
    let server_name = ServerName::try_from("localhost").unwrap();
    let tls_stream = connector
        .connect(server_name, tcp)
        .await
        .expect("TLS handshake with rcgen self-signed cert should succeed");

    let cert_der = captured_cert
        .lock()
        .unwrap()
        .clone()
        .expect("server must present X.509 certificate");
    assert!(!cert_der.is_empty());
    assert!(
        cert_der
            .windows(b"localhost".len())
            .any(|w| w == b"localhost"),
        "self-signed cert should contain localhost SAN"
    );
    assert!(
        cert_der.windows(4).any(|w| w == [127, 0, 0, 1]),
        "self-signed cert should contain 127.0.0.1 SAN"
    );

    let (tls_status, tls_body) = send_raw_http_request(
        tls_stream,
        "POST",
        "/api/gyro",
        &format!("127.0.0.1:{}", https_info.port),
        Some("application/json"),
        br#"{"alpha":0,"beta":90,"gamma":0,"move":"F"}"#,
    )
    .await
    .unwrap();
    assert_eq!(tls_status, 200);
    assert!(tls_body.contains("\"ok\":true"));

    let tls_pkt = tokio::time::timeout(Duration::from_secs(2), tls_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tls_pkt.r#move.as_deref(), Some("F"));

    tls_server.stop().await;
    assert!(TcpStream::connect(tls_addr).await.is_err());
}
