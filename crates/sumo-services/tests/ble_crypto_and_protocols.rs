use sumo_core::Quat;
use sumo_services::ble::crypto::{
    aes128_decrypt_block, aes128_encrypt_block, crc16_modbus, decode_cube_packet,
    derive_mac_salted_key_iv, encode_cube_packet,
};
use sumo_services::ble::protocols::{
    decrypt_and_parse_qiyi_packet, identify_smart_cube_brand, parse_gan_gen2_frame,
    parse_mac_address, parse_moyu_mhc_turn, parse_moyu_my3_frame, parse_qiyi_payload, GanGen2Frame,
    SmartCubeBrandId, GAN_GEN2_IV_BASE, GAN_GEN2_KEY_BASE, MOYU_MY3_IV_BASE, MOYU_MY3_KEY_BASE,
    QIYI_AES_KEY, SMART_CUBE_PROFILES,
};
use sumo_services::ble::{
    check_linux_bluetooth_status, connect_ble_device, connect_virtual_cube,
    evaluate_bluetooth_diagnostics, BleError, SmartCubeEvent,
};

#[test]
fn test_aes128_fips197_known_vector_and_roundtrip() {
    let key: [u8; 16] = [
        0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f,
        0x3c,
    ];
    let plain: [u8; 16] = [
        0x32, 0x43, 0xf6, 0xa8, 0x88, 0x5a, 0x30, 0x8d, 0x31, 0x31, 0x98, 0xa2, 0xe0, 0x37, 0x07,
        0x34,
    ];
    let expected_cipher: [u8; 16] = [
        0x39, 0x25, 0x84, 0x1d, 0x02, 0xdc, 0x09, 0xfb, 0xdc, 0x11, 0x85, 0x97, 0x19, 0x6a, 0x0b,
        0x32,
    ];

    let encrypted = aes128_encrypt_block(&plain, &key);
    assert_eq!(encrypted, expected_cipher);

    let decrypted = aes128_decrypt_block(&encrypted, &key);
    assert_eq!(decrypted, plain);
}

#[test]
fn test_mac_salted_key_iv_and_overlapping_20byte_packet_roundtrip() {
    let mac: [u8; 6] = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
    let (key, iv) = derive_mac_salted_key_iv(&GAN_GEN2_KEY_BASE, &GAN_GEN2_IV_BASE, &mac);

    for i in 0..6 {
        let salt = mac[5 - i] as u16;
        assert_eq!(key[i], ((GAN_GEN2_KEY_BASE[i] as u16 + salt) % 255) as u8);
        assert_eq!(iv[i], ((GAN_GEN2_IV_BASE[i] as u16 + salt) % 255) as u8);
    }
    assert_eq!(&key[6..], &GAN_GEN2_KEY_BASE[6..]);
    assert_eq!(&iv[6..], &GAN_GEN2_IV_BASE[6..]);

    let pkt16 = [
        0x90, 88, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0x11, 0x22, 0x33, 0x44, 0x55,
        0x66,
    ];
    let enc16 = encode_cube_packet(&pkt16, &key, &iv);
    assert_ne!(enc16.as_slice(), &pkt16);
    let dec16 = decode_cube_packet(&enc16, &key, &iv);
    assert_eq!(dec16.as_slice(), &pkt16);

    let pkt20 = [
        0x21, 0x05, 0x40, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc,
        0xdd, 0xee, 0x12, 0x34, 0x56,
    ];
    let enc20 = encode_cube_packet(&pkt20, &key, &iv);
    assert_ne!(enc20.as_slice(), &pkt20);
    let dec20 = decode_cube_packet(&enc20, &key, &iv);
    assert_eq!(dec20.as_slice(), &pkt20);

    // Packets shorter than 16 bytes pass through without panicking.
    assert_eq!(decode_cube_packet(&[1, 2, 3], &key, &iv), vec![1, 2, 3]);
}

#[test]
fn test_crc16_modbus_standard_vector() {
    assert_eq!(crc16_modbus(b"123456789"), 0x4b37);
    assert_eq!(crc16_modbus(&[]), 0xffff);
}

#[test]
fn test_brand_identification_and_mac_parsing() {
    assert_eq!(SMART_CUBE_PROFILES.len(), 4);
    assert_eq!(
        SMART_CUBE_PROFILES[0].service_uuid.to_string(),
        "6e400001-b5a3-f393-e0a9-e50e24dc4179"
    );
    assert_eq!(
        SMART_CUBE_PROFILES[1].service_uuid.to_string(),
        "00001000-0000-1000-8000-00805f9b34fb"
    );
    assert_eq!(
        SMART_CUBE_PROFILES[2].service_uuid.to_string(),
        "0783b03e-7735-b5a0-1760-a305d2795cb0"
    );
    assert_eq!(
        SMART_CUBE_PROFILES[3].service_uuid.to_string(),
        "0000fff0-0000-1000-8000-00805f9b34fb"
    );
    assert_eq!(
        identify_smart_cube_brand("GAN356iCarry"),
        Some(SmartCubeBrandId::GanGen2)
    );
    assert_eq!(
        identify_smart_cube_brand("gan-12ui"),
        Some(SmartCubeBrandId::GanGen2)
    );
    assert_eq!(
        identify_smart_cube_brand("AiCube-12"),
        Some(SmartCubeBrandId::GanGen2)
    );
    assert_eq!(
        identify_smart_cube_brand("MHC-01"),
        Some(SmartCubeBrandId::MoyuMhc)
    );
    assert_eq!(
        identify_smart_cube_brand("WCU_MY3_A1"),
        Some(SmartCubeBrandId::MoyuMy3)
    );
    assert_eq!(
        identify_smart_cube_brand("QY-QYSC-S-1234"),
        Some(SmartCubeBrandId::QiyiQysc)
    );
    assert_eq!(identify_smart_cube_brand("UnknownCube"), None);
    assert_eq!(identify_smart_cube_brand("   "), None);

    assert_eq!(
        parse_mac_address("AA:BB:CC:DD:EE:FF"),
        Some([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff])
    );
    assert_eq!(
        parse_mac_address("aa-bb-cc-dd-ee-ff"),
        Some([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff])
    );
    assert_eq!(parse_mac_address("AA:BB:CC:DD:EE"), None);
    assert_eq!(parse_mac_address("AA:BB:CC:DD:EE:GG"), None);
    assert_eq!(parse_mac_address("AA::BB:CC:DD:EE:FF"), None);
    assert_eq!(parse_mac_address("AA:BB-CC:DD:EE:FF"), None);
    assert_eq!(parse_mac_address("AA:BB:CC:DD:EE:123"), None);
    assert_eq!(parse_mac_address(""), None);
}

fn write_bits_msb(buf: &mut [u8], start_bit: usize, bit_len: usize, val: u32) {
    for i in 0..bit_len {
        let bp = start_bit + i;
        let byte_idx = bp >> 3;
        let bit_in_byte = 7 - (bp & 7);
        let bit = ((val >> (bit_len - 1 - i)) & 1) as u8;
        if bit != 0 {
            buf[byte_idx] |= 1 << bit_in_byte;
        }
    }
}

fn gan_move_code(face: u32, ccw: bool) -> u32 {
    (face << 1) | u32::from(ccw)
}

#[test]
fn test_gan_gen2_move_gyro_battery_and_truncated_frames() {
    // Mode 1: Gyro (90 deg yaw around Y: w = cos(45deg), y = sin(45deg))
    let mut gyro_frame = [0u8; 20];
    let q_comp = (std::f32::consts::FRAC_1_SQRT_2 * 32767.0).round() as i16;
    write_bits_msb(&mut gyro_frame, 0, 4, 1);
    write_bits_msb(&mut gyro_frame, 4, 16, (q_comp as u16) as u32);
    write_bits_msb(&mut gyro_frame, 20, 16, 0);
    write_bits_msb(&mut gyro_frame, 36, 16, (q_comp as u16) as u32);
    write_bits_msb(&mut gyro_frame, 52, 16, 0);

    match parse_gan_gen2_frame(&gyro_frame) {
        Some(GanGen2Frame::Gyro {
            quaternion,
            posture,
        }) => {
            let expected =
                Quat::new(q_comp as f32 / 32767.0, 0.0, q_comp as f32 / 32767.0, 0.0).normalize();
            assert!((quaternion.w - expected.w).abs() < 1e-4);
            assert!((quaternion.y - expected.y).abs() < 1e-4);
            assert!((posture.yaw - std::f32::consts::FRAC_PI_2).abs() < 1e-3);
        }
        other => panic!("expected Gyro frame, got {other:?}"),
    }

    // Mode 1: Negative two's-complement Q15 quaternion components (w=0.5, x=-0.5, y=-0.5, z=0.5)
    let mut neg_gyro_frame = [0u8; 20];
    let pos_half = (0.5f32 * 32767.0).round() as i16;
    let neg_half = (-0.5f32 * 32767.0).round() as i16;
    write_bits_msb(&mut neg_gyro_frame, 0, 4, 1);
    write_bits_msb(&mut neg_gyro_frame, 4, 16, (pos_half as u16) as u32);
    write_bits_msb(&mut neg_gyro_frame, 20, 16, (neg_half as u16) as u32);
    write_bits_msb(&mut neg_gyro_frame, 36, 16, (neg_half as u16) as u32);
    write_bits_msb(&mut neg_gyro_frame, 52, 16, (pos_half as u16) as u32);

    match parse_gan_gen2_frame(&neg_gyro_frame) {
        Some(GanGen2Frame::Gyro { quaternion, .. }) => {
            assert!((quaternion.w - 0.5).abs() < 1e-3);
            assert!((quaternion.x + 0.5).abs() < 1e-3);
            assert!((quaternion.y + 0.5).abs() < 1e-3);
            assert!((quaternion.z - 0.5).abs() < 1e-3);
        }
        other => panic!("expected negative-component Gyro frame, got {other:?}"),
    }

    // Mode 2: Move with 7 slots (3 valid moves + 4 unused slots with 0b11111)
    let mut move_frame = [0u8; 20];
    write_bits_msb(&mut move_frame, 0, 4, 2);
    write_bits_msb(&mut move_frame, 4, 8, 42);
    write_bits_msb(&mut move_frame, 12, 5, gan_move_code(1, false)); // R
    write_bits_msb(&mut move_frame, 17, 5, gan_move_code(0, true)); // U'
    write_bits_msb(&mut move_frame, 22, 5, gan_move_code(2, false)); // F
    for slot in 3..7 {
        write_bits_msb(&mut move_frame, 12 + slot * 5, 5, 0b11111);
    }
    assert_eq!(
        parse_gan_gen2_frame(&move_frame),
        Some(GanGen2Frame::Move {
            serial: 42,
            moves: vec!["R".to_string(), "U'".to_string(), "F".to_string()],
        })
    );

    // Mode 4: Facelets serial
    let mut facelets_frame = [0u8; 20];
    write_bits_msb(&mut facelets_frame, 0, 4, 4);
    write_bits_msb(&mut facelets_frame, 4, 8, 17);
    assert_eq!(
        parse_gan_gen2_frame(&facelets_frame),
        Some(GanGen2Frame::Facelets { serial: 17 })
    );

    // Mode 9: Battery
    let mut bat_frame = [0u8; 20];
    bat_frame[0] = 0x90;
    bat_frame[1] = 87;
    assert_eq!(
        parse_gan_gen2_frame(&bat_frame),
        Some(GanGen2Frame::Battery { level: 87 })
    );

    // Truncated and unknown mode frames must safely return None.
    assert_eq!(parse_gan_gen2_frame(&[]), None);
    assert_eq!(parse_gan_gen2_frame(&[0x90; 15]), None);
    let mut unknown_mode = [0u8; 20];
    write_bits_msb(&mut unknown_mode, 0, 4, 7);
    assert_eq!(parse_gan_gen2_frame(&unknown_mode), None);
}

#[test]
fn test_moyu_mhc_and_qiyi_parsers_and_malformed_rejection() {
    // MoYu MHC 6-axis mapping (CW & CCW)
    let expected_mhc = [
        (0, "D", "D'"),
        (1, "L", "L'"),
        (2, "B", "B'"),
        (3, "R", "R'"),
        (4, "F", "F'"),
        (5, "U", "U'"),
    ];
    for (axis, cw, ccw) in expected_mhc {
        assert_eq!(parse_moyu_mhc_turn(&[axis, 0x01]), Some(cw.to_string()));
        assert_eq!(parse_moyu_mhc_turn(&[axis, 0xff]), Some(ccw.to_string()));
    }
    assert_eq!(parse_moyu_mhc_turn(&[6, 0x01]), None);
    assert_eq!(parse_moyu_mhc_turn(&[255, 0x01]), None);
    assert_eq!(parse_moyu_mhc_turn(&[0]), None);
    assert_eq!(parse_moyu_mhc_turn(&[]), None);

    // MoYu MY3 encrypted frame roundtrip + malformed rejection
    let mac = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
    let (my3_key, my3_iv) = derive_mac_salted_key_iv(&MOYU_MY3_KEY_BASE, &MOYU_MY3_IV_BASE, &mac);
    let mut my3_plain = [0u8; 20];
    write_bits_msb(&mut my3_plain, 0, 4, 2);
    write_bits_msb(&mut my3_plain, 4, 8, 9);
    write_bits_msb(&mut my3_plain, 12, 5, (3 << 1) | 1); // D'
    for slot in 1..7 {
        write_bits_msb(&mut my3_plain, 12 + slot * 5, 5, 0b11111);
    }
    let my3_enc = encode_cube_packet(&my3_plain, &my3_key, &my3_iv);
    assert_eq!(
        parse_moyu_my3_frame(&my3_enc, &mac),
        Some(GanGen2Frame::Move {
            serial: 9,
            moves: vec!["D'".to_string()],
        })
    );
    assert_eq!(parse_moyu_my3_frame(&my3_enc[..15], &mac), None);
    assert_eq!(parse_moyu_my3_frame(&my3_enc[..18], &mac), None);

    // QiYi QY-QYSC payload + AES-ECB + CRC16-Modbus packet verification
    let mut plain = vec![0u8; 48];
    plain[0] = 0xfe;
    plain[1] = 38;
    plain[2] = 0x03;
    plain[34] = 1; // L'
    plain[35] = 92;
    let crc = crc16_modbus(&plain[..36]).to_le_bytes();
    plain[36] = crc[0];
    plain[37] = crc[1];

    let mut encrypted = vec![0u8; 48];
    for off in (0..48).step_by(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(&plain[off..off + 16]);
        encrypted[off..off + 16].copy_from_slice(&aes128_encrypt_block(&block, &QIYI_AES_KEY));
    }

    let parsed = decrypt_and_parse_qiyi_packet(&encrypted).expect("valid QiYi packet");
    assert_eq!(parsed.opcode, 0x03);
    assert_eq!(parsed.r#move.as_deref(), Some("L'"));
    assert_eq!(parsed.battery, Some(92));

    // Corrupt CRC -> rejected
    let mut bad_crc_plain = plain.clone();
    bad_crc_plain[36] ^= 0xff;
    let mut bad_crc_enc = vec![0u8; 48];
    for off in (0..48).step_by(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(&bad_crc_plain[off..off + 16]);
        bad_crc_enc[off..off + 16].copy_from_slice(&aes128_encrypt_block(&block, &QIYI_AES_KEY));
    }
    assert_eq!(decrypt_and_parse_qiyi_packet(&bad_crc_enc), None);

    // Bad header byte -> rejected
    let mut bad_hdr = plain.clone();
    bad_hdr[0] = 0xaa;
    assert_eq!(parse_qiyi_payload(&bad_hdr), None);

    // Out-of-range move byte -> safely yields move: None without panic
    let mut oob_move = plain.clone();
    oob_move[34] = 99;
    let parsed_oob = parse_qiyi_payload(&oob_move).expect("valid header/opcode");
    assert_eq!(parsed_oob.r#move, None);
    assert_eq!(parsed_oob.battery, Some(92));

    // Truncated packets -> None
    assert_eq!(decrypt_and_parse_qiyi_packet(&encrypted[..32]), None);
    assert_eq!(decrypt_and_parse_qiyi_packet(&encrypted[..47]), None);
}

#[tokio::test]
async fn test_bluetooth_diagnostics_matrix_and_virtual_cube_events() {
    // 1. No adapter
    let no_adapter = evaluate_bluetooth_diagnostics(&[], "", None, None);
    assert!(!no_adapter.available);
    assert!(!no_adapter.has_adapter);
    assert!(!no_adapter.blocked);
    assert!(!no_adapter.message.is_empty());

    // 2. Hard blocked
    let hci0 = vec!["hci0".to_string()];
    let hard = evaluate_bluetooth_diagnostics(
        &hci0,
        "0: hci0: Bluetooth\n\tSoft blocked: no\n\tHard blocked: yes\n",
        Some(false),
        None,
    );
    assert!(!hard.available);
    assert!(hard.has_adapter);
    assert!(hard.blocked);
    assert!(hard.message.contains("Hard blocked"));

    // 3. Soft blocked
    let soft = evaluate_bluetooth_diagnostics(
        &hci0,
        "0: hci0: Bluetooth\n\tSoft blocked: yes\n\tHard blocked: no\n",
        Some(false),
        None,
    );
    assert!(!soft.available);
    assert!(soft.has_adapter);
    assert!(soft.blocked);
    assert!(soft.message.contains("rfkill unblock"));

    // 4a. BlueZ unavailable
    let no_bluez = evaluate_bluetooth_diagnostics(
        &hci0,
        "0: hci0: Bluetooth\n\tSoft blocked: no\n\tHard blocked: no\n",
        None,
        None,
    );
    assert!(!no_bluez.available);
    assert!(no_bluez.has_adapter);
    assert!(!no_bluez.powered);
    assert!(!no_bluez.blocked);

    // 4b. BlueZ powered off
    let off = evaluate_bluetooth_diagnostics(
        &hci0,
        "0: hci0: Bluetooth\n\tSoft blocked: no\n\tHard blocked: no\n",
        Some(false),
        Some("hci0"),
    );
    assert!(!off.available);
    assert!(off.has_adapter);
    assert!(!off.powered);
    assert!(!off.blocked);

    // 5. Ready
    let ready = evaluate_bluetooth_diagnostics(
        &hci0,
        "0: hci0: Bluetooth\n\tSoft blocked: no\n\tHard blocked: no\n",
        Some(true),
        Some("sumo-bt"),
    );
    assert!(ready.available);
    assert!(ready.has_adapter);
    assert!(ready.powered);
    assert!(!ready.blocked);
    assert_eq!(ready.adapter_name.as_deref(), Some("sumo-bt"));

    // Virtual cube lifecycle: Connected -> Move -> Disconnected
    let (tx, rx) = async_channel::unbounded();
    let handle = connect_virtual_cube(tx.clone());
    handle.send_virtual_move("R");
    handle.send_virtual_move("U'");
    handle.disconnect();
    handle.send_virtual_move("F"); // ignored after disconnect

    let ev1 = rx.recv().await.expect("connected event");
    assert!(matches!(
        ev1,
        SmartCubeEvent::Connected {
            brand: SmartCubeBrandId::Virtual,
            ..
        }
    ));
    let ev2 = rx.recv().await.expect("first move");
    assert!(matches!(
        ev2,
        SmartCubeEvent::Move { ref notation, .. } if notation == "R"
    ));
    let ev3 = rx.recv().await.expect("second move");
    assert!(matches!(
        ev3,
        SmartCubeEvent::Move { ref notation, .. } if notation == "U'"
    ));
    let ev4 = rx.recv().await.expect("disconnected event");
    assert!(matches!(ev4, SmartCubeEvent::Disconnected { .. }));
    assert!(rx.try_recv().is_err());

    // Dropping a handle also emits Disconnected automatically.
    let drop_handle = connect_virtual_cube(tx);
    let _ = rx.recv().await.expect("connected");
    drop(drop_handle);
    let ev_drop = rx.recv().await.expect("disconnected on drop");
    assert!(matches!(ev_drop, SmartCubeEvent::Disconnected { .. }));

    // Invalid BLE address fails cleanly before probing hardware.
    let (err_tx, _err_rx) = async_channel::unbounded();
    let invalid = connect_ble_device("invalid-mac", SmartCubeBrandId::GanGen2, None, err_tx).await;
    assert!(matches!(invalid, Err(BleError::InvalidAddress(_))));

    // Host Bluetooth diagnostic probe never panics regardless of hardware/daemon presence.
    let live_status = check_linux_bluetooth_status().await;
    assert!(!live_status.message.is_empty());
}
