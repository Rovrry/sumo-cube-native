//! Linux BlueZ D-Bus adapter diagnostics, BLE smart cube scanning/streaming,
//! and virtual cube event bridge.

pub mod crypto;
pub mod protocols;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bluer::{AdapterEvent, Address, DiscoveryFilter, DiscoveryTransport};
use futures_util::{pin_mut, StreamExt};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::process::Command;
use tokio::sync::watch;

use self::crypto::{decode_cube_packet, derive_mac_salted_key_iv};
use self::protocols::{
    decrypt_and_parse_qiyi_packet, identify_smart_cube_brand, identify_smart_cube_by_uuids,
    parse_gan_gen2_frame, parse_moyu_mhc_turn, parse_moyu_my3_frame, profile_for_brand,
    GanGen2Frame, SmartCubeBrandId, GAN_AICUBE_IV_BASE, GAN_AICUBE_KEY_BASE, GAN_GEN2_IV_BASE,
    GAN_GEN2_KEY_BASE,
};

/// Errors produced by BlueZ smart cube discovery and GATT connection management.
#[derive(Debug, Error)]
pub enum BleError {
    #[error("蓝牙不可用：{0}")]
    BluetoothUnavailable(String),
    #[error("无效的蓝牙设备地址：{0}")]
    InvalidAddress(String),
    #[error("不支持通过 BlueZ 连接虚拟设备：{0}")]
    InvalidBrand(String),
    #[error("未发现支持的蓝牙智能魔方设备")]
    NoDeviceFound,
    #[error("未找到目标设备的 GATT 服务或通知特征（{0}）")]
    CharacteristicNotFound(String),
    #[error("BlueZ 蓝牙通信失败：{0}")]
    Bluez(#[from] bluer::Error),
    #[error("蓝牙连接超时：{0}")]
    Timeout(String),
}

/// Snapshot of Linux Bluetooth hardware, rfkill block status, and BlueZ adapter state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BluetoothAdapterStatus {
    pub available: bool,
    pub has_adapter: bool,
    pub powered: bool,
    pub blocked: bool,
    pub adapter_name: Option<String>,
    pub message: String,
}

fn rfkill_has_yes(output: &str, prefix: &str) -> bool {
    let prefix_lower = prefix.to_ascii_lowercase();
    output.lines().any(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower
            .strip_prefix(&prefix_lower)
            .is_some_and(|rest| rest.trim() == "yes")
    })
}

/// Evaluates adapter presence, rfkill output, and BlueZ power status into actionable diagnostics.
pub fn evaluate_bluetooth_diagnostics(
    adapters: &[String],
    rfkill_output: &str,
    bluez_powered: Option<bool>,
    bluez_name: Option<&str>,
) -> BluetoothAdapterStatus {
    let Some(first_adapter) = adapters.first() else {
        return BluetoothAdapterStatus {
            available: false,
            has_adapter: false,
            powered: false,
            blocked: false,
            adapter_name: None,
            message: "未检测到蓝牙硬件：当前 Linux 电脑没有蓝牙适配器，请插入 USB 蓝牙适配器或先使用虚拟智能魔方。".to_string(),
        };
    };

    let resolved_name = bluez_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| Some(first_adapter.clone()));

    if rfkill_has_yes(rfkill_output, "Hard blocked:") {
        return BluetoothAdapterStatus {
            available: false,
            has_adapter: true,
            powered: false,
            blocked: true,
            adapter_name: resolved_name,
            message:
                "蓝牙硬件开关已被物理关闭（Hard blocked），请先打开笔记本蓝牙/飞行模式物理开关。"
                    .to_string(),
        };
    }

    if rfkill_has_yes(rfkill_output, "Soft blocked:") {
        return BluetoothAdapterStatus {
            available: false,
            has_adapter: true,
            powered: false,
            blocked: true,
            adapter_name: resolved_name,
            message: "电脑蓝牙未开启：请先点击系统右上角打开蓝牙开关（或在终端运行 rfkill unblock bluetooth && bluetoothctl power on）。".to_string(),
        };
    }

    match bluez_powered {
        None => BluetoothAdapterStatus {
            available: false,
            has_adapter: true,
            powered: false,
            blocked: false,
            adapter_name: resolved_name,
            message: "Linux 蓝牙服务（BlueZ）未启动或控制器未就绪：请先打开系统蓝牙，或在终端执行 sudo systemctl start bluetooth。".to_string(),
        },
        Some(false) => BluetoothAdapterStatus {
            available: false,
            has_adapter: true,
            powered: false,
            blocked: false,
            adapter_name: resolved_name,
            message: "电脑蓝牙未开启：请先在系统设置 / 顶部状态栏打开蓝牙开关，然后再点击连接。".to_string(),
        },
        Some(true) => BluetoothAdapterStatus {
            available: true,
            has_adapter: true,
            powered: true,
            blocked: false,
            adapter_name: resolved_name,
            message: "Linux 蓝牙适配器已就绪".to_string(),
        },
    }
}

async fn read_sysfs_bluetooth_adapters() -> Vec<String> {
    let mut adapters = Vec::new();
    let Ok(mut entries) = tokio::fs::read_dir("/sys/class/bluetooth").await else {
        return adapters;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if let Some(name) = entry.file_name().to_str() {
            if name.starts_with("hci") {
                adapters.push(name.to_string());
            }
        }
    }
    adapters.sort();
    adapters
}

fn build_rfkill_command() -> Command {
    let mut cmd = Command::new("rfkill");
    cmd.args(["list", "bluetooth"])
        .env("LC_ALL", "C")
        .env("LANG", "C");
    cmd
}

async fn read_rfkill_bluetooth_output() -> String {
    let fut = build_rfkill_command().output();
    match tokio::time::timeout(Duration::from_millis(1500), fut).await {
        Ok(Ok(out)) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            format!("{stdout}\n{stderr}")
        }
        _ => String::new(),
    }
}

/// Probes `/sys/class/bluetooth`, `rfkill`, and BlueZ D-Bus to report Linux Bluetooth readiness.
pub async fn check_linux_bluetooth_status() -> BluetoothAdapterStatus {
    let adapters = read_sysfs_bluetooth_adapters().await;
    if adapters.is_empty() {
        return evaluate_bluetooth_diagnostics(&[], "", None, None);
    }

    let rfkill_out = read_rfkill_bluetooth_output().await;
    let (bluez_powered, bluez_name) = match bluer::Session::new().await {
        Ok(session) => match session.default_adapter().await {
            Ok(adapter) => {
                let powered = adapter.is_powered().await.ok();
                let name = adapter
                    .alias()
                    .await
                    .ok()
                    .or_else(|| Some(adapter.name().to_string()));
                (powered, name)
            }
            Err(_) => (None, None),
        },
        Err(_) => (None, None),
    };

    evaluate_bluetooth_diagnostics(&adapters, &rfkill_out, bluez_powered, bluez_name.as_deref())
}

/// Asynchronous events streamed from an active smart cube or virtual cube session.
#[derive(Debug, Clone, PartialEq)]
pub enum SmartCubeEvent {
    Connected {
        device_name: String,
        brand: SmartCubeBrandId,
        mac: Option<String>,
    },
    Disconnected {
        reason: String,
    },
    Move {
        notation: String,
        timestamp_ms: u64,
    },
    Gyro {
        quaternion: sumo_core::Quat,
        posture: sumo_core::EulerYxz,
    },
    Battery {
        level: u8,
    },
    StatusMessage(String),
    Error(String),
}

/// Smart cube device discovered during a BlueZ LE scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannedCubeDevice {
    pub address: String,
    pub name: String,
    pub brand: SmartCubeBrandId,
    pub rssi: Option<i16>,
}

/// Handle to an active virtual or BlueZ smart cube connection; dropping it cleans up automatically.
pub struct SmartCubeConnectionHandle {
    brand: SmartCubeBrandId,
    tx: async_channel::Sender<SmartCubeEvent>,
    disconnected: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
}

impl SmartCubeConnectionHandle {
    /// Returns the brand associated with this active connection handle.
    pub fn brand(&self) -> SmartCubeBrandId {
        self.brand
    }

    /// Returns `true` until disconnected or dropped.
    pub fn is_connected(&self) -> bool {
        !self.disconnected.load(Ordering::SeqCst)
    }

    /// Disconnects the smart cube and stops background BLE notification streaming.
    pub fn disconnect(&self) {
        self.disconnect_with_reason("已主动断开智能魔方连接");
    }

    /// Injects a move notation event when connected in virtual cube mode.
    pub fn send_virtual_move(&self, notation: &str) {
        if self.brand != SmartCubeBrandId::Virtual || !self.is_connected() {
            return;
        }
        let trimmed = notation.trim();
        if trimmed.is_empty() {
            return;
        }
        let _ = self.tx.try_send(SmartCubeEvent::Move {
            notation: trimmed.to_string(),
            timestamp_ms: now_timestamp_ms(),
        });
    }

    fn disconnect_with_reason(&self, reason: &str) {
        if let Some(cancel_tx) = &self.cancel_tx {
            let _ = cancel_tx.send(true);
        }
        emit_disconnected_once(&self.disconnected, &self.tx, reason);
    }
}

impl Drop for SmartCubeConnectionHandle {
    fn drop(&mut self) {
        self.disconnect_with_reason("连接句柄已释放");
    }
}

fn now_timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn emit_disconnected_once(
    disconnected: &AtomicBool,
    tx: &async_channel::Sender<SmartCubeEvent>,
    reason: &str,
) {
    if !disconnected.swap(true, Ordering::SeqCst) {
        let _ = tx.try_send(SmartCubeEvent::Disconnected {
            reason: reason.to_string(),
        });
    }
}

fn format_mac_bytes(mac: &[u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// Opens a virtual smart cube session immediately without touching Bluetooth hardware.
pub fn connect_virtual_cube(
    tx: async_channel::Sender<SmartCubeEvent>,
) -> SmartCubeConnectionHandle {
    let _ = tx.try_send(SmartCubeEvent::Connected {
        device_name: "Virtual SmartCube".to_string(),
        brand: SmartCubeBrandId::Virtual,
        mac: None,
    });
    SmartCubeConnectionHandle {
        brand: SmartCubeBrandId::Virtual,
        tx,
        disconnected: Arc::new(AtomicBool::new(false)),
        cancel_tx: None,
    }
}

async fn inspect_scanned_device(
    adapter: &bluer::Adapter,
    addr: Address,
) -> Option<ScannedCubeDevice> {
    let device = adapter.device(addr).ok()?;
    let advertised_name = device.name().await.ok().flatten();
    let uuids: Vec<uuid::Uuid> = device
        .uuids()
        .await
        .ok()
        .flatten()
        .map(|set| set.into_iter().collect())
        .unwrap_or_default();

    let brand = advertised_name
        .as_deref()
        .and_then(identify_smart_cube_brand)
        .or_else(|| identify_smart_cube_by_uuids(&uuids))?;

    let rssi = device.rssi().await.ok().flatten();
    let display_name = advertised_name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| format!("{} ({})", brand.short_label(), addr));

    Some(ScannedCubeDevice {
        address: addr.to_string(),
        name: display_name,
        brand,
        rssi,
    })
}

/// Scans nearby BLE devices via BlueZ for `timeout_ms` and returns supported smart cubes sorted by RSSI.
pub async fn scan_ble_cubes(timeout_ms: u64) -> Result<Vec<ScannedCubeDevice>, BleError> {
    let status = check_linux_bluetooth_status().await;
    if !status.available {
        return Err(BleError::BluetoothUnavailable(status.message));
    }

    let session = bluer::Session::new().await?;
    let adapter = session.default_adapter().await?;
    if !adapter.is_powered().await? {
        return Err(BleError::BluetoothUnavailable(
            "电脑蓝牙未开启：请先在系统设置打开蓝牙开关。".to_string(),
        ));
    }

    let filter = DiscoveryFilter {
        transport: DiscoveryTransport::Le,
        ..Default::default()
    };
    let _ = adapter.set_discovery_filter(filter).await;

    let mut found: BTreeMap<Address, ScannedCubeDevice> = BTreeMap::new();
    {
        let discover = adapter.discover_devices_with_changes().await?;
        pin_mut!(discover);

        let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms.clamp(300, 30_000)));
        pin_mut!(deadline);

        loop {
            tokio::select! {
                _ = &mut deadline => break,
                evt = discover.next() => {
                    match evt {
                        Some(AdapterEvent::DeviceAdded(addr)) => {
                            if let Some(scanned) = inspect_scanned_device(&adapter, addr).await {
                                found.insert(addr, scanned);
                            }
                        }
                        Some(AdapterEvent::DeviceRemoved(addr)) => {
                            found.remove(&addr);
                        }
                        Some(_) => {}
                        None => break,
                    }
                }
            }
        }
    }

    let mut devices: Vec<ScannedCubeDevice> = found.into_values().collect();
    devices.sort_by(|a, b| {
        b.rssi
            .unwrap_or(i16::MIN)
            .cmp(&a.rssi.unwrap_or(i16::MIN))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.address.cmp(&b.address))
    });
    Ok(devices)
}

#[derive(Debug)]
struct BleDecoderState {
    brand: SmartCubeBrandId,
    mac: [u8; 6],
    gan_key: [u8; 16],
    gan_iv: [u8; 16],
    last_move_serial: Option<u8>,
}

impl BleDecoderState {
    fn new(brand: SmartCubeBrandId, device_name: &str, mac: [u8; 6]) -> Self {
        let is_aicube = device_name
            .trim()
            .to_ascii_lowercase()
            .starts_with("aicube");
        let (gan_key, gan_iv) = if is_aicube {
            derive_mac_salted_key_iv(&GAN_AICUBE_KEY_BASE, &GAN_AICUBE_IV_BASE, &mac)
        } else {
            derive_mac_salted_key_iv(&GAN_GEN2_KEY_BASE, &GAN_GEN2_IV_BASE, &mac)
        };
        Self {
            brand,
            mac,
            gan_key,
            gan_iv,
            last_move_serial: None,
        }
    }

    fn dispatch_gan_like_frame(
        &mut self,
        frame: GanGen2Frame,
        timestamp_ms: u64,
        out: &mut Vec<SmartCubeEvent>,
    ) {
        match frame {
            GanGen2Frame::Battery { level } => out.push(SmartCubeEvent::Battery { level }),
            GanGen2Frame::Gyro {
                quaternion,
                posture,
            } => out.push(SmartCubeEvent::Gyro {
                quaternion,
                posture,
            }),
            GanGen2Frame::Move { serial, moves } => match self.last_move_serial {
                None => {
                    self.last_move_serial = Some(serial);
                    if let Some(first) = moves.first() {
                        out.push(SmartCubeEvent::Move {
                            notation: first.clone(),
                            timestamp_ms,
                        });
                    }
                }
                Some(prev) => {
                    let delta = serial.wrapping_sub(prev) as usize;
                    self.last_move_serial = Some(serial);
                    let count = delta.min(moves.len());
                    for mv in moves[..count].iter().rev() {
                        out.push(SmartCubeEvent::Move {
                            notation: mv.clone(),
                            timestamp_ms,
                        });
                    }
                }
            },
            GanGen2Frame::Facelets { .. } => {}
        }
    }

    fn decode_notification(&mut self, raw: &[u8], timestamp_ms: u64) -> Vec<SmartCubeEvent> {
        let mut out = Vec::new();
        match self.brand {
            SmartCubeBrandId::Virtual => {}
            SmartCubeBrandId::MoyuMhc => {
                if let Some(notation) = parse_moyu_mhc_turn(raw) {
                    out.push(SmartCubeEvent::Move {
                        notation,
                        timestamp_ms,
                    });
                }
            }
            SmartCubeBrandId::GanGen2 => {
                if raw.len() < 16 {
                    return out;
                }
                let slice = &raw[..raw.len().min(20)];
                let plain = decode_cube_packet(slice, &self.gan_key, &self.gan_iv);
                if let Some(frame) = parse_gan_gen2_frame(&plain) {
                    self.dispatch_gan_like_frame(frame, timestamp_ms, &mut out);
                }
            }
            SmartCubeBrandId::MoyuMy3 => {
                if let Some(frame) = parse_moyu_my3_frame(raw, &self.mac) {
                    self.dispatch_gan_like_frame(frame, timestamp_ms, &mut out);
                }
            }
            SmartCubeBrandId::QiyiQysc => {
                if let Some(parsed) = decrypt_and_parse_qiyi_packet(raw) {
                    if let Some(level) = parsed.battery {
                        out.push(SmartCubeEvent::Battery { level });
                    }
                    if let Some(notation) = parsed.r#move {
                        out.push(SmartCubeEvent::Move {
                            notation,
                            timestamp_ms,
                        });
                    }
                }
            }
        }
        out
    }
}

async fn connect_with_retry(device: &bluer::Device) -> Result<(), BleError> {
    if device.is_connected().await? {
        return Ok(());
    }
    let mut attempts = 0u8;
    loop {
        attempts += 1;
        let connect_fut = tokio::time::timeout(Duration::from_secs(12), device.connect());
        match connect_fut.await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(err)) if attempts < 2 => {
                let _ = err;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Ok(Err(err)) => return Err(BleError::Bluez(err)),
            Err(_) => {
                return Err(BleError::Timeout(
                    "连接蓝牙魔方超时，请确认魔方处于唤醒状态".to_string(),
                ))
            }
        }
    }
}

async fn find_notify_characteristic(
    device: &bluer::Device,
    service_uuid: uuid::Uuid,
    notify_uuid: uuid::Uuid,
) -> Result<bluer::gatt::remote::Characteristic, BleError> {
    let services = tokio::time::timeout(Duration::from_secs(10), device.services())
        .await
        .map_err(|_| BleError::Timeout("读取 GATT 服务列表超时".to_string()))??;

    for service in services {
        if service.uuid().await? == service_uuid {
            for ch in service.characteristics().await? {
                if ch.uuid().await? == notify_uuid {
                    return Ok(ch);
                }
            }
        }
    }
    Err(BleError::CharacteristicNotFound(format!(
        "service={service_uuid}, notify={notify_uuid}"
    )))
}

/// Connects to a discovered BLE smart cube address, subscribes to notifications, and streams events.
pub async fn connect_ble_device(
    address: &str,
    brand: SmartCubeBrandId,
    mac_override: Option<[u8; 6]>,
    tx: async_channel::Sender<SmartCubeEvent>,
) -> Result<SmartCubeConnectionHandle, BleError> {
    if brand == SmartCubeBrandId::Virtual {
        return Err(BleError::InvalidBrand(
            "Virtual smart cube must use connect_virtual_cube".to_string(),
        ));
    }
    let profile = profile_for_brand(brand)
        .ok_or_else(|| BleError::InvalidBrand(format!("unsupported brand: {brand}")))?;
    let addr: Address = address
        .trim()
        .parse()
        .map_err(|_| BleError::InvalidAddress(address.to_string()))?;

    let status = check_linux_bluetooth_status().await;
    if !status.available {
        return Err(BleError::BluetoothUnavailable(status.message));
    }

    let session = bluer::Session::new().await?;
    let adapter = session.default_adapter().await?;
    let device = adapter.device(addr)?;

    let device_name = device
        .name()
        .await
        .ok()
        .flatten()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| profile.short_label.to_string());

    connect_with_retry(&device).await?;

    let notify_char = match find_notify_characteristic(
        &device,
        profile.service_uuid,
        profile.notify_uuid,
    )
    .await
    {
        Ok(ch) => ch,
        Err(err) => {
            let _ = device.disconnect().await;
            return Err(err);
        }
    };

    let notify_stream = match notify_char.notify().await {
        Ok(stream) => stream,
        Err(err) => {
            let _ = device.disconnect().await;
            return Err(BleError::Bluez(err));
        }
    };

    let effective_mac = mac_override.unwrap_or(addr.0);
    let mac_label = format_mac_bytes(&effective_mac);
    let disconnected = Arc::new(AtomicBool::new(false));
    let (cancel_tx, mut cancel_rx) = watch::channel(false);

    let task_tx = tx.clone();
    let task_disconnected = Arc::clone(&disconnected);
    let mut decoder = BleDecoderState::new(brand, &device_name, effective_mac);

    if tx
        .send(SmartCubeEvent::Connected {
            device_name,
            brand,
            mac: Some(mac_label),
        })
        .await
        .is_err()
    {
        {
            let _stop_notify = notify_stream;
        }
        let _ = device.disconnect().await;
        disconnected.store(true, Ordering::SeqCst);
        return Ok(SmartCubeConnectionHandle {
            brand,
            tx,
            disconnected,
            cancel_tx: None,
        });
    }

    tokio::spawn(async move {
        let disconnect_reason = {
            pin_mut!(notify_stream);
            loop {
                tokio::select! {
                    res = cancel_rx.changed() => {
                        if res.is_err() || *cancel_rx.borrow() {
                            break "已主动断开智能魔方连接";
                        }
                    }
                    maybe_payload = notify_stream.next() => {
                        let Some(payload) = maybe_payload else {
                            break "魔方蓝牙连接已断开";
                        };
                        let ts = now_timestamp_ms();
                        let mut receiver_closed = false;
                        for evt in decoder.decode_notification(&payload, ts) {
                            if task_tx.send(evt).await.is_err() {
                                receiver_closed = true;
                                break;
                            }
                        }
                        if receiver_closed || task_tx.is_closed() {
                            break "事件接收端已关闭";
                        }
                    }
                }
            }
        };

        // notify_stream dropped above, stopping GATT notifications via BlueZ SingleSessionToken.
        let _ = device.disconnect().await;
        emit_disconnected_once(&task_disconnected, &task_tx, disconnect_reason);
    });

    Ok(SmartCubeConnectionHandle {
        brand,
        tx,
        disconnected,
        cancel_tx: Some(cancel_tx),
    })
}

/// Convenience helper: scans nearby BLE smart cubes and connects to the best matching device.
pub async fn connect_ble_cube(
    preferred_brand: Option<SmartCubeBrandId>,
    tx: async_channel::Sender<SmartCubeEvent>,
) -> Result<SmartCubeConnectionHandle, BleError> {
    if preferred_brand == Some(SmartCubeBrandId::Virtual) {
        return Ok(connect_virtual_cube(tx));
    }

    let scanned = scan_ble_cubes(4000).await?;
    let target = match preferred_brand {
        Some(brand) => scanned.into_iter().find(|dev| dev.brand == brand),
        None => scanned.into_iter().next(),
    }
    .ok_or(BleError::NoDeviceFound)?;

    connect_ble_device(&target.address, target.brand, None, tx).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ble::crypto::{aes128_encrypt_block, crc16_modbus, encode_cube_packet};
    use crate::ble::protocols::{MOYU_MY3_IV_BASE, MOYU_MY3_KEY_BASE, QIYI_AES_KEY};

    fn write_bits_msb(buf: &mut [u8], start_bit: usize, bit_len: usize, val: u32) {
        for i in 0..bit_len {
            let bp = start_bit + i;
            let byte_idx = bp >> 3;
            let bit_in_byte = 7 - (bp & 7);
            if ((val >> (bit_len - 1 - i)) & 1) != 0 {
                buf[byte_idx] |= 1 << bit_in_byte;
            }
        }
    }

    #[test]
    fn gan_gen2_decoder_replays_missing_moves_in_chronological_order() {
        let mac = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
        let mut decoder = BleDecoderState::new(SmartCubeBrandId::GanGen2, "GAN356iCarry", mac);
        let (key, iv) = derive_mac_salted_key_iv(&GAN_GEN2_KEY_BASE, &GAN_GEN2_IV_BASE, &mac);

        // First move packet: serial=10, slot0 = R (face=1, power=0 => 2)
        let mut p1 = [0u8; 20];
        write_bits_msb(&mut p1, 0, 4, 2);
        write_bits_msb(&mut p1, 4, 8, 10);
        write_bits_msb(&mut p1, 12, 5, 2);
        for slot in 1..7 {
            write_bits_msb(&mut p1, 12 + slot * 5, 5, 0b11111);
        }
        let e1 = encode_cube_packet(&p1, &key, &iv);
        let evs1 = decoder.decode_notification(&e1, 100);
        assert_eq!(
            evs1,
            vec![SmartCubeEvent::Move {
                notation: "R".to_string(),
                timestamp_ms: 100
            }]
        );

        // Next packet jumped 2 moves: serial=12, slot0=U' (newest), slot1=F (older missed)
        let mut p2 = [0u8; 20];
        write_bits_msb(&mut p2, 0, 4, 2);
        write_bits_msb(&mut p2, 4, 8, 12);
        write_bits_msb(&mut p2, 12, 5, 1); // U'
        write_bits_msb(&mut p2, 17, 5, 4); // F
        for slot in 2..7 {
            write_bits_msb(&mut p2, 12 + slot * 5, 5, 0b11111);
        }
        let e2 = encode_cube_packet(&p2, &key, &iv);
        let evs2 = decoder.decode_notification(&e2, 200);
        assert_eq!(
            evs2,
            vec![
                SmartCubeEvent::Move {
                    notation: "F".to_string(),
                    timestamp_ms: 200
                },
                SmartCubeEvent::Move {
                    notation: "U'".to_string(),
                    timestamp_ms: 200
                },
            ]
        );
    }

    #[test]
    fn decoder_dispatches_mhc_my3_and_qiyi_events() {
        let mac = [0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc];

        // MoYu MHC plaintext
        let mut mhc = BleDecoderState::new(SmartCubeBrandId::MoyuMhc, "MHC-01", mac);
        assert_eq!(
            mhc.decode_notification(&[5, 0xff], 50),
            vec![SmartCubeEvent::Move {
                notation: "U'".to_string(),
                timestamp_ms: 50
            }]
        );

        // MoYu MY3 battery
        let mut my3 = BleDecoderState::new(SmartCubeBrandId::MoyuMy3, "WCU_MY3_A1", mac);
        let (my3_key, my3_iv) =
            derive_mac_salted_key_iv(&MOYU_MY3_KEY_BASE, &MOYU_MY3_IV_BASE, &mac);
        let mut bat = [0u8; 20];
        bat[0] = 0x90;
        bat[1] = 76;
        let my3_enc = encode_cube_packet(&bat, &my3_key, &my3_iv);
        assert_eq!(
            my3.decode_notification(&my3_enc, 60),
            vec![SmartCubeEvent::Battery { level: 76 }]
        );

        // QiYi QYSC battery + move
        let mut qiyi = BleDecoderState::new(SmartCubeBrandId::QiyiQysc, "QY-QYSC-S-01", mac);
        let mut plain = [0u8; 48];
        plain[0] = 0xfe;
        plain[1] = 38;
        plain[2] = 0x03;
        plain[34] = 4; // R
        plain[35] = 88;
        let crc = crc16_modbus(&plain[..36]).to_le_bytes();
        plain[36] = crc[0];
        plain[37] = crc[1];
        let mut enc = [0u8; 48];
        for off in (0..48).step_by(16) {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(&plain[off..off + 16]);
            enc[off..off + 16].copy_from_slice(&aes128_encrypt_block(&blk, &QIYI_AES_KEY));
        }
        assert_eq!(
            qiyi.decode_notification(&enc, 70),
            vec![
                SmartCubeEvent::Battery { level: 88 },
                SmartCubeEvent::Move {
                    notation: "R".to_string(),
                    timestamp_ms: 70
                },
            ]
        );
    }

    #[test]
    fn decoder_handles_16byte_gan_packets_and_my3_serial_replay_dedup() {
        let mac = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];

        // 16-byte GanGen2 battery notification (mode 9)
        let mut gan = BleDecoderState::new(SmartCubeBrandId::GanGen2, "GAN356iCarry", mac);
        let (gan_key, gan_iv) =
            derive_mac_salted_key_iv(&GAN_GEN2_KEY_BASE, &GAN_GEN2_IV_BASE, &mac);
        let mut bat16 = [0u8; 16];
        bat16[0] = 0x90;
        bat16[1] = 64;
        let enc_bat16 = encode_cube_packet(&bat16, &gan_key, &gan_iv);
        assert_eq!(
            gan.decode_notification(&enc_bat16, 10),
            vec![SmartCubeEvent::Battery { level: 64 }]
        );

        // 15-byte truncated GanGen2 packet returns nothing cleanly
        assert!(gan.decode_notification(&enc_bat16[..15], 11).is_empty());

        // MoYu MY3 move serial replay + duplicate serial suppression + u8 wrap-around
        let mut my3 = BleDecoderState::new(SmartCubeBrandId::MoyuMy3, "WCU_MY3_A1", mac);
        let (my3_key, my3_iv) =
            derive_mac_salted_key_iv(&MOYU_MY3_KEY_BASE, &MOYU_MY3_IV_BASE, &mac);

        // Initial packet: serial = 254, slot0 = R
        let mut p1 = [0u8; 20];
        write_bits_msb(&mut p1, 0, 4, 2);
        write_bits_msb(&mut p1, 4, 8, 254);
        write_bits_msb(&mut p1, 12, 5, 2); // R
        for slot in 1..7 {
            write_bits_msb(&mut p1, 12 + slot * 5, 5, 0b11111);
        }
        let e1 = encode_cube_packet(&p1, &my3_key, &my3_iv);
        assert_eq!(
            my3.decode_notification(&e1, 100),
            vec![SmartCubeEvent::Move {
                notation: "R".to_string(),
                timestamp_ms: 100
            }]
        );

        // Duplicate serial = 254 -> deduplicated (empty)
        assert!(my3.decode_notification(&e1, 110).is_empty());

        // Wrap-around jump across 255 -> 0 -> 1 (delta = 3): slot0=L (newest), slot1=U', slot2=F (oldest)
        let mut p2 = [0u8; 20];
        write_bits_msb(&mut p2, 0, 4, 2);
        write_bits_msb(&mut p2, 4, 8, 1);
        write_bits_msb(&mut p2, 12, 5, 8); // L (face=4, ccw=0)
        write_bits_msb(&mut p2, 17, 5, 1); // U' (face=0, ccw=1)
        write_bits_msb(&mut p2, 22, 5, 4); // F (face=2, ccw=0)
        for slot in 3..7 {
            write_bits_msb(&mut p2, 12 + slot * 5, 5, 0b11111);
        }
        let e2 = encode_cube_packet(&p2, &my3_key, &my3_iv);
        assert_eq!(
            my3.decode_notification(&e2, 200),
            vec![
                SmartCubeEvent::Move {
                    notation: "F".to_string(),
                    timestamp_ms: 200
                },
                SmartCubeEvent::Move {
                    notation: "U'".to_string(),
                    timestamp_ms: 200
                },
                SmartCubeEvent::Move {
                    notation: "L".to_string(),
                    timestamp_ms: 200
                },
            ]
        );
    }

    #[test]
    fn rfkill_command_forces_c_locale() {
        let cmd = build_rfkill_command();
        let envs: BTreeMap<String, String> = cmd
            .as_std()
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
            .collect();
        assert_eq!(envs.get("LC_ALL").map(String::as_str), Some("C"));
        assert_eq!(envs.get("LANG").map(String::as_str), Some("C"));
    }
}
