//! Multi-brand smart cube BLE protocol profiles, UUID definitions, and packet parsers.
//!
//! Supported protocols:
//! - GAN Gen2 / AiCube / CubeBridge (`GAN*`, `MG*`, `AiCube*`)
//! - MoYu MHC (`MHC*`, Service `0x1000`)
//! - MoYu WCU_MY3 / WeiLong AI (`WCU_MY3*`, `MY3*`)
//! - QiYi QY-QYSC (`QY-QYSC*`, Service `0xFFF0`)

use std::fmt;

use serde::{Deserialize, Serialize};
use sumo_core::{EulerYxz, Quat};
use uuid::Uuid;

use super::crypto::{
    aes128_decrypt_block, crc16_modbus, decode_cube_packet, derive_mac_salted_key_iv,
};

/// Publicly documented interoperability base key for GAN Gen2 cubes.
pub const GAN_GEN2_KEY_BASE: [u8; 16] =
    [1, 2, 66, 40, 49, 145, 22, 7, 32, 5, 24, 84, 66, 17, 18, 83];
/// Publicly documented interoperability base IV for GAN Gen2 cubes.
pub const GAN_GEN2_IV_BASE: [u8; 16] = [
    17, 3, 50, 40, 33, 1, 118, 39, 32, 149, 120, 20, 50, 18, 2, 67,
];

/// Publicly documented interoperability base key for GAN AiCube variants.
pub const GAN_AICUBE_KEY_BASE: [u8; 16] =
    [5, 18, 2, 69, 2, 1, 41, 86, 18, 120, 18, 118, 129, 1, 8, 3];
/// Publicly documented interoperability base IV for GAN AiCube variants.
pub const GAN_AICUBE_IV_BASE: [u8; 16] =
    [1, 68, 40, 6, 134, 33, 34, 40, 81, 5, 8, 49, 130, 2, 33, 6];

/// Publicly documented interoperability base key for MoYu WCU_MY3 cubes.
pub const MOYU_MY3_KEY_BASE: [u8; 16] = [
    21, 119, 58, 92, 103, 14, 45, 31, 23, 103, 42, 19, 155, 103, 82, 87,
];
/// Publicly documented interoperability base IV for MoYu WCU_MY3 cubes.
pub const MOYU_MY3_IV_BASE: [u8; 16] = [
    17, 35, 38, 37, 134, 42, 44, 59, 85, 6, 127, 49, 126, 103, 33, 87,
];

/// Publicly documented AES-128-ECB key for QiYi QY-QYSC cubes.
pub const QIYI_AES_KEY: [u8; 16] = [
    87, 177, 249, 171, 205, 90, 232, 167, 156, 185, 140, 231, 87, 140, 81, 8,
];

const URFDLB: [&str; 6] = ["U", "R", "F", "D", "L", "B"];
const MHC_AXIS_MAP: [usize; 6] = [3, 4, 5, 1, 2, 0];
const QY_AXIS_MAP: [usize; 6] = [4, 1, 3, 0, 2, 5];

const fn ble_uuid16(short: u16) -> Uuid {
    Uuid::from_u128(((short as u128) << 96) | 0x0000_0000_0000_1000_8000_0080_5f9b_34fb)
}

/// Supported smart cube hardware families plus the built-in virtual cube.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SmartCubeBrandId {
    Virtual,
    GanGen2,
    MoyuMhc,
    MoyuMy3,
    QiyiQysc,
}

impl SmartCubeBrandId {
    /// Human-readable short brand name.
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Virtual => "虚拟智能魔方",
            Self::GanGen2 => "GAN Gen2",
            Self::MoyuMhc => "魔域 MHC",
            Self::MoyuMy3 => "魔域 MY3",
            Self::QiyiQysc => "奇艺 QYSC",
        }
    }
}

impl fmt::Display for SmartCubeBrandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short_label())
    }
}

/// GATT UUIDs, advertised name prefixes, and capability flags for one hardware family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartCubeBrandProfile {
    pub id: SmartCubeBrandId,
    pub label: &'static str,
    pub short_label: &'static str,
    pub service_uuid: Uuid,
    pub notify_uuid: Uuid,
    pub write_uuid: Uuid,
    pub name_prefixes: &'static [&'static str],
    pub supports_gyro: bool,
}

/// Canonical profiles for the four supported physical smart cube protocols.
pub const SMART_CUBE_PROFILES: [SmartCubeBrandProfile; 4] = [
    SmartCubeBrandProfile {
        id: SmartCubeBrandId::GanGen2,
        label: "GAN Gen2 蓝牙直连",
        short_label: "GAN Gen2",
        service_uuid: Uuid::from_u128(0x6e400001_b5a3_f393_e0a9_e50e24dc4179),
        notify_uuid: Uuid::from_u128(0x28be4cb6_cd67_11e9_a32f_2a2ae2dbcce4),
        write_uuid: Uuid::from_u128(0x28be4a4a_cd67_11e9_a32f_2a2ae2dbcce4),
        name_prefixes: &["GAN", "MG", "AiCube"],
        supports_gyro: true,
    },
    SmartCubeBrandProfile {
        id: SmartCubeBrandId::MoyuMhc,
        label: "魔域 MoYu MHC",
        short_label: "魔域 MHC",
        service_uuid: ble_uuid16(0x1000),
        notify_uuid: ble_uuid16(0x1003),
        write_uuid: ble_uuid16(0x1001),
        name_prefixes: &["MHC"],
        supports_gyro: false,
    },
    SmartCubeBrandProfile {
        id: SmartCubeBrandId::MoyuMy3,
        label: "魔域 MoYu WCU_MY3 / 威龙 AI",
        short_label: "魔域 MY3",
        service_uuid: Uuid::from_u128(0x0783b03e_7735_b5a0_1760_a305d2795cb0),
        notify_uuid: Uuid::from_u128(0x0783b03e_7735_b5a0_1760_a305d2795cb1),
        write_uuid: Uuid::from_u128(0x0783b03e_7735_b5a0_1760_a305d2795cb2),
        name_prefixes: &["WCU_MY3", "MY3"],
        supports_gyro: true,
    },
    SmartCubeBrandProfile {
        id: SmartCubeBrandId::QiyiQysc,
        label: "奇艺 QiYi QY-QYSC",
        short_label: "奇艺 QYSC",
        service_uuid: ble_uuid16(0xfff0),
        notify_uuid: ble_uuid16(0xfff6),
        write_uuid: ble_uuid16(0xfff6),
        name_prefixes: &["QY-QYSC"],
        supports_gyro: false,
    },
];

/// Looks up the static GATT profile for a physical smart cube brand.
pub fn profile_for_brand(brand: SmartCubeBrandId) -> Option<&'static SmartCubeBrandProfile> {
    SMART_CUBE_PROFILES.iter().find(|p| p.id == brand)
}

/// Identifies a smart cube protocol family from its advertised BLE device name.
pub fn identify_smart_cube_brand(device_name: &str) -> Option<SmartCubeBrandId> {
    let trimmed = device_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    for profile in &SMART_CUBE_PROFILES {
        if profile
            .name_prefixes
            .iter()
            .any(|prefix| lower.starts_with(&prefix.to_ascii_lowercase()))
        {
            return Some(profile.id);
        }
    }
    None
}

/// Identifies a smart cube brand from advertised primary service UUIDs.
pub fn identify_smart_cube_by_uuids(uuids: &[Uuid]) -> Option<SmartCubeBrandId> {
    for profile in &SMART_CUBE_PROFILES {
        if uuids.contains(&profile.service_uuid) {
            return Some(profile.id);
        }
    }
    None
}

/// Parses a colon- or hyphen-delimited 6-octet MAC address into display-order bytes.
pub fn parse_mac_address(mac_str: &str) -> Option<[u8; 6]> {
    let trimmed = mac_str.trim();
    if trimmed.is_empty() {
        return None;
    }
    let has_colon = trimmed.contains(':');
    let has_dash = trimmed.contains('-');
    if has_colon == has_dash {
        return None;
    }
    let sep = if has_colon { ':' } else { '-' };
    let parts: Vec<&str> = trimmed.split(sep).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut bytes = [0u8; 6];
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() || part.len() > 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        bytes[idx] = u8::from_str_radix(part, 16).ok()?;
    }
    Some(bytes)
}

/// Decoded GAN Gen2 / MoYu MY3 notification payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GanGen2Frame {
    Gyro { quaternion: Quat, posture: EulerYxz },
    Move { serial: u8, moves: Vec<String> },
    Facelets { serial: u8 },
    Battery { level: u8 },
}

fn read_bits_msb(buf: &[u8], start_bit: usize, bit_len: usize) -> u32 {
    let mut val = 0u32;
    for i in 0..bit_len {
        let bp = start_bit + i;
        let byte_idx = bp >> 3;
        let bit_in_byte = 7 - (bp & 7);
        let bit = buf
            .get(byte_idx)
            .map(|b| ((b >> bit_in_byte) & 1) as u32)
            .unwrap_or(0);
        val = (val << 1) | bit;
    }
    val
}

/// Parses a decrypted 16- or 20-byte GAN Gen2 notification frame.
pub fn parse_gan_gen2_frame(frame: &[u8]) -> Option<GanGen2Frame> {
    if frame.len() < 16 {
        return None;
    }
    let mode = read_bits_msb(frame, 0, 4);
    match mode {
        1 => {
            let qw = (read_bits_msb(frame, 4, 16) as u16 as i16) as f32 / 32767.0;
            let qx = (read_bits_msb(frame, 20, 16) as u16 as i16) as f32 / 32767.0;
            let qy = (read_bits_msb(frame, 36, 16) as u16 as i16) as f32 / 32767.0;
            let qz = (read_bits_msb(frame, 52, 16) as u16 as i16) as f32 / 32767.0;
            let quaternion = Quat::new(qw, qx, qy, qz).normalize();
            let posture = quaternion.to_euler_yxz();
            Some(GanGen2Frame::Gyro {
                quaternion,
                posture,
            })
        }
        2 => {
            let serial = read_bits_msb(frame, 4, 8) as u8;
            let mut moves = Vec::new();
            for slot in 0..7 {
                let code = read_bits_msb(frame, 12 + slot * 5, 5);
                let face_idx = (code >> 1) as usize;
                let power = code & 1;
                if let Some(face) = URFDLB.get(face_idx) {
                    if power == 1 {
                        moves.push(format!("{face}'"));
                    } else {
                        moves.push((*face).to_string());
                    }
                }
            }
            Some(GanGen2Frame::Move { serial, moves })
        }
        4 => {
            let serial = read_bits_msb(frame, 4, 8) as u8;
            Some(GanGen2Frame::Facelets { serial })
        }
        9 => {
            let level = (read_bits_msb(frame, 8, 8) as u8).min(100);
            Some(GanGen2Frame::Battery { level })
        }
        _ => None,
    }
}

/// Parses a plaintext MoYu MHC turn notification (characteristic `0x1003`).
pub fn parse_moyu_mhc_turn(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 {
        return None;
    }
    let raw_face = bytes[0] as usize;
    let face_idx = *MHC_AXIS_MAP.get(raw_face)?;
    let face = *URFDLB.get(face_idx)?;
    let is_ccw = bytes[1] >= 0x80;
    Some(if is_ccw {
        format!("{face}'")
    } else {
        face.to_string()
    })
}

/// Decrypts and parses a MAC-salted MoYu WCU_MY3 notification packet (`16` or `20` bytes).
pub fn parse_moyu_my3_frame(encrypted: &[u8], mac: &[u8; 6]) -> Option<GanGen2Frame> {
    let slice = match encrypted.len() {
        len if len >= 20 => &encrypted[..20],
        16 => &encrypted[..16],
        _ => return None,
    };
    let (key, iv) = derive_mac_salted_key_iv(&MOYU_MY3_KEY_BASE, &MOYU_MY3_IV_BASE, mac);
    let plain = decode_cube_packet(slice, &key, &iv);
    parse_gan_gen2_frame(&plain)
}

/// Decoded QiYi QY-QYSC state/move notification fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QiyiParsedPayload {
    pub opcode: u8,
    pub r#move: Option<String>,
    pub battery: Option<u8>,
}

/// Parses an already-decrypted QiYi QY-QYSC notification payload.
pub fn parse_qiyi_payload(decrypted: &[u8]) -> Option<QiyiParsedPayload> {
    if decrypted.len() < 36 || decrypted[0] != 0xfe {
        return None;
    }
    let opcode = decrypted[2];
    if opcode != 0x03 && opcode != 0x02 {
        return None;
    }

    let raw_move = decrypted[34];
    let r#move = if (1..=12).contains(&raw_move) {
        let axis_slot = ((raw_move - 1) >> 1) as usize;
        QY_AXIS_MAP.get(axis_slot).and_then(|&face_idx| {
            URFDLB.get(face_idx).map(|face| {
                if raw_move % 2 == 1 {
                    format!("{face}'")
                } else {
                    (*face).to_string()
                }
            })
        })
    } else {
        None
    };

    let battery = (decrypted[35] <= 100).then_some(decrypted[35]);
    Some(QiyiParsedPayload {
        opcode,
        r#move,
        battery,
    })
}

/// Decrypts an AES-128-ECB QiYi QY-QYSC notification packet, verifies CRC-16/Modbus, and parses it.
pub fn decrypt_and_parse_qiyi_packet(encrypted: &[u8]) -> Option<QiyiParsedPayload> {
    if encrypted.len() < 48 || !encrypted.len().is_multiple_of(16) {
        return None;
    }

    let mut plain = vec![0u8; encrypted.len()];
    for off in (0..encrypted.len()).step_by(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(&encrypted[off..off + 16]);
        let dec = aes128_decrypt_block(&block, &QIYI_AES_KEY);
        plain[off..off + 16].copy_from_slice(&dec);
    }

    if plain[0] != 0xfe {
        return None;
    }

    let frame_len = plain[1] as usize;
    if frame_len < 38 || frame_len > plain.len() {
        return None;
    }

    let expected_crc = crc16_modbus(&plain[..frame_len - 2]);
    let actual_crc = u16::from_le_bytes([plain[frame_len - 2], plain[frame_len - 1]]);
    if expected_crc != actual_crc {
        return None;
    }

    parse_qiyi_payload(&plain[..frame_len])
}
