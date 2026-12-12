use serde_json::Value;
use sumo_core::{
    format_formula, invert_formula, invert_move_token, is_valid_move_token, mirror_formula_lr,
    mirror_move_token_lr, normalize_token, resolve_canonical_move, rotate_formula_y,
    validate_formula, AppLocale, CubeMode, EntityType, ExportDataV1, ExportPayloadV1,
    FormulaRecord, GripHand, ImageType, PresetPackDefinition, SolvePenalty, SolveRecord,
    SolveSource, StateSetRelRecord, TimerStartMode, WcaColorId, WorldRecordPreset,
};

#[test]
fn test_normalize_prime2_tokens() {
    assert_eq!(normalize_token("R'2"), "R2'");
    assert_eq!(normalize_token("Rw'2"), "Rw2'");
    assert_eq!(normalize_token("3Rw'2"), "3Rw2'");
    assert_eq!(normalize_token("2R'2"), "2R2'");
    assert_eq!(normalize_token("R2'"), "R2'");
    assert_eq!(normalize_token("'2"), "'2");
}

#[test]
fn test_validate_3x3_standard_and_wide() {
    let res = validate_formula("R U R' U' r u2 M'", CubeMode::Cube3x3).unwrap();
    assert_eq!(res.formatted, "R U R' U' r u2 M'");
    assert_eq!(res.tokens, vec!["R", "U", "R'", "U'", "r", "u2", "M'"]);

    assert_eq!(format_formula("RUR'U'", CubeMode::Cube3x3), "R U R' U'");
    assert_eq!(format_formula("m' U2 m", CubeMode::Cube3x3), "M' U2 M");
    assert_eq!(format_formula("R'2 U2", CubeMode::Cube3x3), "R2' U2");
    assert_eq!(
        format_formula("（R U R’ U’）3", CubeMode::Cube3x3),
        "(R U R' U')3"
    );

    let tok_res = validate_formula("(R U R' U') R' F R2", CubeMode::Cube3x3).unwrap();
    assert_eq!(
        tok_res.tokens,
        vec!["(", "R", "U", "R'", "U'", ")", "R'", "F", "R2"]
    );
}

#[test]
fn test_validate_2x2_rejects_slice_moves() {
    assert!(validate_formula("M U M'", CubeMode::Cube2x2).is_err());
    assert!(validate_formula("r U R' U'", CubeMode::Cube2x2).is_err());
    assert!(validate_formula("R U' R F2 R' U R'", CubeMode::Cube2x2).is_ok());
}

#[test]
fn test_validate_4x4_digit_boundary_ambiguity_rejected() {
    let err_u23fw = validate_formula("U23Fw", CubeMode::Cube4x4).unwrap_err();
    assert!(err_u23fw.to_string().contains("空格"));

    let err_u2r = validate_formula("U2R", CubeMode::Cube4x4).unwrap_err();
    assert!(err_u2r.to_string().contains("空格"));

    let err_r2l = validate_formula("R'2L", CubeMode::Cube4x4).unwrap_err();
    assert!(err_r2l.to_string().contains("空格"));

    let ok_1 = validate_formula("U2 3Fw", CubeMode::Cube4x4).unwrap();
    assert_eq!(ok_1.formatted, "U2 3Fw");

    let ok_2 = validate_formula("U2 R", CubeMode::Cube4x4).unwrap();
    assert_eq!(ok_2.formatted, "U2 R");

    let ok_3 = validate_formula("R2x", CubeMode::Cube4x4).unwrap();
    assert_eq!(ok_3.formatted, "R2 x");

    let parity = validate_formula(
        "2R2 B2 U2 2L U2 2R' U2 2R U2 F2 2R F2 2L' B2 2R2",
        CubeMode::Cube4x4,
    )
    .unwrap();
    assert!(parity.formatted.contains("2R2"));
    assert_eq!(resolve_canonical_move("2R2", CubeMode::Cube4x4), "MR2");
    assert_eq!(resolve_canonical_move("MR2", CubeMode::Cube4x4), "MR2");
}

#[test]
fn test_validate_rejects_empty_and_malformed_inputs() {
    assert!(validate_formula("", CubeMode::Cube3x3).is_err());
    assert!(validate_formula("   ", CubeMode::Cube3x3).is_err());
    assert!(validate_formula("(R U R'", CubeMode::Cube3x3).is_err());
    assert!(validate_formula("R U R')", CubeMode::Cube3x3).is_err());
    assert!(validate_formula("()", CubeMode::Cube3x3).is_err());
    assert!(validate_formula("()2", CubeMode::Cube3x3).is_err());
    assert!(validate_formula("R U K", CubeMode::Cube3x3).is_err());
    assert!(validate_formula("3", CubeMode::Cube3x3).is_err());
    assert_eq!(format_formula("R U K", CubeMode::Cube3x3), "R U K");
}

#[test]
fn test_invert_and_mirror_formula() {
    assert_eq!(
        invert_formula("R U R' U'", CubeMode::Cube3x3).unwrap(),
        "U R U' R'"
    );
    assert_eq!(
        invert_formula("(R U R' U')3", CubeMode::Cube3x3).unwrap(),
        "U R U' R' U R U' R' U R U' R'"
    );
    assert!(invert_formula("R U K", CubeMode::Cube3x3).is_err());

    assert_eq!(
        mirror_formula_lr("R U R' U'", CubeMode::Cube3x3).unwrap(),
        "L' U' L U"
    );
    assert_eq!(
        mirror_formula_lr("(R U R' U')3", CubeMode::Cube3x3).unwrap(),
        "(L' U' L U)3"
    );
    assert_eq!(
        mirror_formula_lr("r U R' U' M U R U' R'", CubeMode::Cube3x3).unwrap(),
        "l' U' L U M U' L' U L"
    );
    assert_eq!(
        mirror_formula_lr("x R' U R' D2 R U' R' D2 R2", CubeMode::Cube3x3).unwrap(),
        "x L U' L D2 L' U L D2 L2"
    );
    assert_eq!(
        mirror_formula_lr("Uw' R U R' F R' F' R Uw", CubeMode::Cube4x4).unwrap(),
        "Uw L' U' L F' L F L' Uw'"
    );
    assert!(mirror_formula_lr("bad!", CubeMode::Cube3x3).is_err());
}

#[test]
fn test_rotate_formula_y() {
    assert_eq!(
        rotate_formula_y("R U R' U'", 1, CubeMode::Cube3x3).unwrap(),
        "F U F' U'"
    );
    assert_eq!(
        rotate_formula_y("R U R' U'", 2, CubeMode::Cube3x3).unwrap(),
        "L U L' U'"
    );
    assert_eq!(
        rotate_formula_y("R U R' U'", -1, CubeMode::Cube3x3).unwrap(),
        "B U B' U'"
    );
    assert_eq!(
        rotate_formula_y("R U R' U'", 4, CubeMode::Cube3x3).unwrap(),
        "R U R' U'"
    );
    assert_eq!(
        rotate_formula_y("M U M' U'", 1, CubeMode::Cube3x3).unwrap(),
        "S' U S U'"
    );
    assert_eq!(
        rotate_formula_y("x R U z", 1, CubeMode::Cube3x3).unwrap(),
        "z F U x'"
    );
    assert_eq!(
        rotate_formula_y("(Rw U 2R' E)2", 1, CubeMode::Cube4x4).unwrap(),
        "(Fw U 2F' E)2"
    );
    assert!(rotate_formula_y("R U K", 1, CubeMode::Cube3x3).is_err());
}

#[test]
fn test_domain_serde_camel_case() {
    let formula = FormulaRecord {
        id: Some(1),
        state_id: 10,
        content: "R U R' U'".to_string(),
        formatted: "R U R' U'".to_string(),
        hand: GripHand::Middle,
        remark: "Sexy move".to_string(),
        mastered: true,
        is_scramble: false,
        sort: 0,
        cube_mode: CubeMode::Cube3x3,
        create_time: "2026-12-12T00:00:00Z".to_string(),
    };
    let formula_json: Value = serde_json::to_value(&formula).unwrap();
    assert_eq!(formula_json["stateId"], 10);
    assert_eq!(formula_json["hand"], "middle");
    assert_eq!(formula_json["isScramble"], false);
    assert_eq!(formula_json["cubeMode"], "3x3");
    assert_eq!(formula_json["createTime"], "2026-12-12T00:00:00Z");

    let payload = ExportPayloadV1 {
        schema_version: 1,
        app: "cubebase-linux".to_string(),
        exported_at: "2026-12-12T00:00:00Z".to_string(),
        data: ExportDataV1 {
            modules: vec![],
            sets: vec![],
            states: vec![],
            state_set_rel: vec![StateSetRelRecord {
                id: Some(2),
                state_id: 10,
                set_id: 3,
                sort: 1,
                cube_mode: CubeMode::Cube4x4,
            }],
            formulas: vec![formula],
            letter_images: vec![],
        },
    };
    let payload_json: Value = serde_json::to_value(&payload).unwrap();
    assert_eq!(payload_json["schemaVersion"], 1);
    assert_eq!(payload_json["exportedAt"], "2026-12-12T00:00:00Z");
    assert!(payload_json["data"]["stateSetRel"].is_array());
    assert_eq!(payload_json["data"]["stateSetRel"][0]["cubeMode"], "4x4");
    assert!(payload_json["data"]["letterImages"].is_array());

    let encoded_payload = payload.to_json_string().unwrap();
    let decoded_payload = ExportPayloadV1::from_json_str(&encoded_payload).unwrap();
    assert_eq!(decoded_payload, payload);

    assert_eq!(
        serde_json::to_value(EntityType::BuiltIn).unwrap(),
        "builtIn"
    );
    assert_eq!(serde_json::to_value(GripHand::None).unwrap(), "");
    assert_eq!(serde_json::to_value(ImageType::Empty).unwrap(), "");
    assert_eq!(serde_json::to_value(AppLocale::ZhCn).unwrap(), "zh-CN");
    assert_eq!(serde_json::to_value(AppLocale::EnUs).unwrap(), "en-US");
    assert_eq!(serde_json::to_value(WcaColorId::White).unwrap(), "white");
    assert_eq!(serde_json::to_value(SolvePenalty::Plus2).unwrap(), "+2");
    assert_eq!(serde_json::to_value(SolvePenalty::Dnf).unwrap(), "DNF");
    assert_eq!(serde_json::to_value(TimerStartMode::Hold).unwrap(), "hold");

    let solve = SolveRecord {
        id: None,
        cube_mode: CubeMode::Cube3x3,
        time_ms: 2510,
        penalty: SolvePenalty::Ok,
        scramble: "R U".to_string(),
        solution: Some("U' R'".to_string()),
        source: Some(SolveSource::SmartCube),
        created_at: "2026-12-12T00:00:00Z".to_string(),
    };
    let solve_json: Value = serde_json::to_value(&solve).unwrap();
    assert_eq!(solve_json["timeMs"], 2510);
    assert_eq!(solve_json["source"], "smart-cube");
    assert!(solve_json.get("id").is_none());

    let p2: PresetPackDefinition =
        serde_json::from_str(include_str!("../../../assets/presets/2x2.json")).unwrap();
    let p3: PresetPackDefinition =
        serde_json::from_str(include_str!("../../../assets/presets/3x3.json")).unwrap();
    let p4: PresetPackDefinition =
        serde_json::from_str(include_str!("../../../assets/presets/4x4.json")).unwrap();
    let wr: Vec<WorldRecordPreset> =
        serde_json::from_str(include_str!("../../../assets/presets/world_records.json")).unwrap();

    assert_eq!(p2.modules.iter().map(|m| m.states.len()).sum::<usize>(), 24);
    assert_eq!(
        p3.modules.iter().map(|m| m.states.len()).sum::<usize>(),
        302
    );
    assert_eq!(p4.modules.iter().map(|m| m.states.len()).sum::<usize>(), 18);
    assert_eq!(wr.len(), 3);

    for (pack, mode) in [
        (&p2, CubeMode::Cube2x2),
        (&p3, CubeMode::Cube3x3),
        (&p4, CubeMode::Cube4x4),
    ] {
        for module in &pack.modules {
            for state in &module.states {
                for formula in &state.formulas {
                    assert!(
                        validate_formula(&formula.content, mode).is_ok(),
                        "preset {} formula failed validation: {}",
                        state.preset_key,
                        formula.content
                    );
                }
            }
        }
    }

    for record in &wr {
        assert!(validate_formula(&record.scramble, CubeMode::Cube3x3).is_ok());
        assert!(validate_formula(&record.solution, CubeMode::Cube3x3).is_ok());
    }
}

#[test]
fn test_transforms_nested_and_edge_cases() {
    assert_eq!(
        invert_formula("(R (U R')2)2", CubeMode::Cube3x3).unwrap(),
        "R U' R U' R' R U' R U' R'"
    );
    assert_eq!(
        rotate_formula_y("M2' S2", 1, CubeMode::Cube3x3).unwrap(),
        "S2 M2"
    );
    assert_eq!(
        rotate_formula_y("R2' U2'", 1, CubeMode::Cube3x3).unwrap(),
        "F2' U2'"
    );
    assert_eq!(
        rotate_formula_y(
            &rotate_formula_y("R2' U2'", 1, CubeMode::Cube3x3).unwrap(),
            -1,
            CubeMode::Cube3x3
        )
        .unwrap(),
        "R2' U2'"
    );
    assert!(invert_formula("(R U)9999", CubeMode::Cube3x3).is_err());
    assert_eq!(
        validate_formula("(R U R' U') 2R", CubeMode::Cube4x4)
            .unwrap()
            .tokens,
        vec!["(", "R", "U", "R'", "U'", ")", "2R"]
    );

    // Direct token helpers normalize R'2 and curly apostrophe inputs.
    assert_eq!(invert_move_token("R'2"), "R2");
    assert_eq!(invert_move_token("R’2"), "R2");
    assert_eq!(invert_move_token("R’"), "R");
    assert_eq!(mirror_move_token_lr("R'2"), "L2");
    assert_eq!(mirror_move_token_lr("M'2"), "M2");
    assert_eq!(mirror_move_token_lr("x'2"), "x2");
    assert_eq!(resolve_canonical_move("2R'2", CubeMode::Cube4x4), "MR2'");
    assert_eq!(resolve_canonical_move(" m’ ", CubeMode::Cube3x3), "M'");
    assert!(is_valid_move_token(" m’ ", CubeMode::Cube3x3));
}
