//! Pure Rust FIPS-197 AES-128-ECB block cipher, MAC-salted overlapping packet codec,
//! and CRC-16/Modbus helper for multi-brand smart cube BLE interoperability.

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const fn build_inv_sbox() -> [u8; 256] {
    let mut inv = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        inv[SBOX[i] as usize] = i as u8;
        i += 1;
    }
    inv
}

const INV_SBOX: [u8; 256] = build_inv_sbox();

const RCON: [u8; 11] = [
    0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36,
];

#[inline]
const fn xtime(a: u8) -> u8 {
    let shifted = a << 1;
    if (a & 0x80) != 0 {
        shifted ^ 0x1b
    } else {
        shifted
    }
}

#[inline]
fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            res ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    res
}

fn expand_aes128_key(key: &[u8; 16]) -> [u8; 176] {
    let mut rk = [0u8; 176];
    rk[..16].copy_from_slice(key);
    for i in 4..44 {
        let prev = (i - 1) * 4;
        let mut t0 = rk[prev];
        let mut t1 = rk[prev + 1];
        let mut t2 = rk[prev + 2];
        let mut t3 = rk[prev + 3];
        if i % 4 == 0 {
            let tmp = t0;
            t0 = SBOX[t1 as usize] ^ RCON[i / 4];
            t1 = SBOX[t2 as usize];
            t2 = SBOX[t3 as usize];
            t3 = SBOX[tmp as usize];
        }
        let base = (i - 4) * 4;
        let dst = i * 4;
        rk[dst] = rk[base] ^ t0;
        rk[dst + 1] = rk[base + 1] ^ t1;
        rk[dst + 2] = rk[base + 2] ^ t2;
        rk[dst + 3] = rk[base + 3] ^ t3;
    }
    rk
}

#[inline]
fn add_round_key(state: &mut [u8; 16], rk: &[u8; 176], round: usize) {
    let off = round * 16;
    for (dst, src) in state.iter_mut().zip(&rk[off..off + 16]) {
        *dst ^= *src;
    }
}

/// Encrypts a single 16-byte block with FIPS-197 AES-128-ECB.
pub fn aes128_encrypt_block(input: &[u8; 16], key: &[u8; 16]) -> [u8; 16] {
    let rk = expand_aes128_key(key);
    let mut s = *input;
    add_round_key(&mut s, &rk, 0);

    for round in 1..=10 {
        for byte in &mut s {
            *byte = SBOX[*byte as usize];
        }

        // ShiftRows
        let t = s[1];
        s[1] = s[5];
        s[5] = s[9];
        s[9] = s[13];
        s[13] = t;

        s.swap(2, 10);
        s.swap(6, 14);

        let t = s[15];
        s[15] = s[11];
        s[11] = s[7];
        s[7] = s[3];
        s[3] = t;

        if round < 10 {
            for c in 0..4 {
                let i = c * 4;
                let a0 = s[i];
                let a1 = s[i + 1];
                let a2 = s[i + 2];
                let a3 = s[i + 3];
                s[i] = gmul(a0, 2) ^ gmul(a1, 3) ^ a2 ^ a3;
                s[i + 1] = a0 ^ gmul(a1, 2) ^ gmul(a2, 3) ^ a3;
                s[i + 2] = a0 ^ a1 ^ gmul(a2, 2) ^ gmul(a3, 3);
                s[i + 3] = gmul(a0, 3) ^ a1 ^ a2 ^ gmul(a3, 2);
            }
        }

        add_round_key(&mut s, &rk, round);
    }

    s
}

/// Decrypts a single 16-byte block with FIPS-197 AES-128-ECB.
pub fn aes128_decrypt_block(input: &[u8; 16], key: &[u8; 16]) -> [u8; 16] {
    let rk = expand_aes128_key(key);
    let mut s = *input;
    add_round_key(&mut s, &rk, 10);

    for round in (0..=9).rev() {
        // InvShiftRows
        let t = s[13];
        s[13] = s[9];
        s[9] = s[5];
        s[5] = s[1];
        s[1] = t;

        s.swap(2, 10);
        s.swap(6, 14);

        let t = s[3];
        s[3] = s[7];
        s[7] = s[11];
        s[11] = s[15];
        s[15] = t;

        for byte in &mut s {
            *byte = INV_SBOX[*byte as usize];
        }

        add_round_key(&mut s, &rk, round);

        if round > 0 {
            for c in 0..4 {
                let i = c * 4;
                let a0 = s[i];
                let a1 = s[i + 1];
                let a2 = s[i + 2];
                let a3 = s[i + 3];
                s[i] = gmul(a0, 0x0e) ^ gmul(a1, 0x0b) ^ gmul(a2, 0x0d) ^ gmul(a3, 0x09);
                s[i + 1] = gmul(a0, 0x09) ^ gmul(a1, 0x0e) ^ gmul(a2, 0x0b) ^ gmul(a3, 0x0d);
                s[i + 2] = gmul(a0, 0x0d) ^ gmul(a1, 0x09) ^ gmul(a2, 0x0e) ^ gmul(a3, 0x0b);
                s[i + 3] = gmul(a0, 0x0b) ^ gmul(a1, 0x0d) ^ gmul(a2, 0x09) ^ gmul(a3, 0x0e);
            }
        }
    }

    s
}

/// Derives per-cube 16-byte key & IV from protocol base constants and a 6-byte display-order MAC.
pub fn derive_mac_salted_key_iv(
    key_base: &[u8; 16],
    iv_base: &[u8; 16],
    mac: &[u8; 6],
) -> ([u8; 16], [u8; 16]) {
    let mut key = *key_base;
    let mut iv = *iv_base;
    for i in 0..6 {
        let salt = mac[5 - i] as u16;
        key[i] = ((key[i] as u16 + salt) % 255) as u8;
        iv[i] = ((iv[i] as u16 + salt) % 255) as u8;
    }
    (key, iv)
}

fn transform_block_at(buf: &mut [u8], offset: usize, key: &[u8; 16], iv: &[u8; 16], encrypt: bool) {
    let mut block = [0u8; 16];
    block.copy_from_slice(&buf[offset..offset + 16]);
    if encrypt {
        for (dst, iv_byte) in block.iter_mut().zip(iv) {
            *dst ^= *iv_byte;
        }
        let encrypted = aes128_encrypt_block(&block, key);
        buf[offset..offset + 16].copy_from_slice(&encrypted);
    } else {
        let mut decrypted = aes128_decrypt_block(&block, key);
        for (dst, iv_byte) in decrypted.iter_mut().zip(iv) {
            *dst ^= *iv_byte;
        }
        buf[offset..offset + 16].copy_from_slice(&decrypted);
    }
}

/// Encodes a 16- or 20-byte GAN/MoYu-MY3 BLE packet using overlapping CBC-XOR + AES-128.
pub fn encode_cube_packet(data: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Vec<u8> {
    let mut out = data.to_vec();
    if out.len() < 16 {
        return out;
    }
    transform_block_at(&mut out, 0, key, iv, true);
    if out.len() > 16 {
        let off = out.len() - 16;
        transform_block_at(&mut out, off, key, iv, true);
    }
    out
}

/// Decodes a 16- or 20-byte GAN/MoYu-MY3 BLE packet (tail block first if `len > 16`, then front).
pub fn decode_cube_packet(data: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Vec<u8> {
    let mut out = data.to_vec();
    if out.len() < 16 {
        return out;
    }
    if out.len() > 16 {
        let off = out.len() - 16;
        transform_block_at(&mut out, off, key, iv, false);
    }
    transform_block_at(&mut out, 0, key, iv, false);
    out
}

/// Computes standard CRC-16/Modbus (polynomial `0xA001`, init `0xFFFF`).
pub fn crc16_modbus(bytes: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for &byte in bytes {
        crc ^= byte as u16;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xa001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}
