use std::collections::HashSet;

use rand::rngs::StdRng;
use rand::SeedableRng;
use sumo_core::{
    analyze_solve_detailed, analyze_solve_local, build_l1_l3_system_prompt, compute_best_ao5,
    compute_timer_stats, extract_streaming_coaching_preview, format_analysis_report_to_markdown,
    format_timer_ms, generate_scramble, invert_formula, load_preset_pack, load_world_records,
    merge_external_llm_into_report, sanitize_svg, validate_formula, AiApiProtocol, AiThinkingDepth,
    AppLocale, CfopPhaseId, CubeMode, CubeState, ExternalLlmMeta, FaceColor, PauseThresholdMode,
    PhaseRating, SolveAnalysisInput, SolvePenalty, SolveRecord, SolveSource, TimerMachine,
    TimerPhase, TimerStartMode, TimerStats, TimingSource, HOLD_THRESHOLD_MS,
};

fn make_solve(time_ms: u64, penalty: SolvePenalty) -> SolveRecord {
    SolveRecord {
        id: None,
        cube_mode: CubeMode::Cube3x3,
        time_ms,
        penalty,
        scramble: "R U R' U'".to_string(),
        solution: None,
        source: Some(SolveSource::Manual),
        created_at: "2026-12-12T00:00:00Z".to_string(),
    }
}

fn move_face_base(token: &str) -> &str {
    token.trim_end_matches(['\'', '2'])
}

fn axis_group(face: &str) -> u8 {
    match face {
        "U" | "D" | "Uw" => 0,
        "R" | "L" | "Rw" => 1,
        "F" | "B" | "Fw" => 2,
        other => panic!("unexpected scramble face base: {other}"),
    }
}

#[test]
fn test_all_344_presets_load_and_validate() {
    let pack_2 = load_preset_pack(CubeMode::Cube2x2);
    let pack_3 = load_preset_pack(CubeMode::Cube3x3);
    let pack_4 = load_preset_pack(CubeMode::Cube4x4);

    assert_eq!(pack_2.cube_mode, CubeMode::Cube2x2);
    assert_eq!(pack_3.cube_mode, CubeMode::Cube3x3);
    assert_eq!(pack_4.cube_mode, CubeMode::Cube4x4);

    let count_2: usize = pack_2.modules.iter().map(|m| m.states.len()).sum();
    let count_3: usize = pack_3.modules.iter().map(|m| m.states.len()).sum();
    let count_4: usize = pack_4.modules.iter().map(|m| m.states.len()).sum();

    assert_eq!(count_2, 24);
    assert_eq!(count_3, 302);
    assert_eq!(count_4, 18);
    assert_eq!(count_2 + count_3 + count_4, 344);

    let mut seen_keys = HashSet::new();

    for (mode, pack) in [
        (CubeMode::Cube2x2, pack_2),
        (CubeMode::Cube3x3, pack_3),
        (CubeMode::Cube4x4, pack_4),
    ] {
        for module in &pack.modules {
            assert!(
                sanitize_svg(&module.icon_svg).is_some(),
                "module {} iconSvg failed sanitize_svg",
                module.name
            );

            for state in &module.states {
                assert!(!state.preset_key.trim().is_empty());
                assert!(
                    seen_keys.insert(state.preset_key.clone()),
                    "duplicate presetKey found: {}",
                    state.preset_key
                );
                assert!(
                    module.groups.contains(&state.group),
                    "state {} group '{}' missing in module groups",
                    state.preset_key,
                    state.group
                );
                assert!(
                    !state.formulas.is_empty(),
                    "state {} must have at least one formula",
                    state.preset_key
                );

                let clean_svg = sanitize_svg(&state.image_svg).unwrap_or_else(|| {
                    panic!("state {} imageSvg failed sanitize_svg", state.preset_key)
                });
                assert!(roxmltree::Document::parse(&clean_svg).is_ok());

                for formula in &state.formulas {
                    assert!(
                        validate_formula(&formula.content, mode).is_ok(),
                        "preset {} formula '{}' failed validate_formula",
                        state.preset_key,
                        formula.content
                    );

                    let mut sim = CubeState::solved(mode);
                    sim.apply_formula(&formula.content).unwrap_or_else(|err| {
                        panic!(
                            "preset {} formula '{}' failed apply_formula: {err}",
                            state.preset_key, formula.content
                        )
                    });

                    let mut case_state =
                        CubeState::from_algorithm_case(&formula.content, mode, false)
                            .unwrap_or_else(|err| {
                                panic!(
                                    "preset {} formula '{}' failed from_algorithm_case: {err}",
                                    state.preset_key, formula.content
                                )
                            });
                    case_state.apply_formula(&formula.content).unwrap();
                    assert!(
                        case_state.is_solved(),
                        "preset {} formula '{}' did not round-trip back to solved",
                        state.preset_key,
                        formula.content
                    );
                }
            }
        }
    }

    assert_eq!(seen_keys.len(), 344);

    let world_records = load_world_records();
    assert!(world_records.len() >= 3);
    for wr in world_records {
        assert!(validate_formula(&wr.scramble, CubeMode::Cube3x3).is_ok());
        assert!(validate_formula(&wr.inspection, CubeMode::Cube3x3).is_ok());
        assert!(validate_formula(&wr.solution, CubeMode::Cube3x3).is_ok());

        let mut cube = CubeState::solved(CubeMode::Cube3x3);
        cube.apply_formula(&wr.scramble).unwrap();
        cube.apply_formula(&wr.inspection).unwrap();
        cube.apply_formula(&wr.solution).unwrap();
        assert!(
            cube.is_solved(),
            "world record {} replay did not restore solved state",
            wr.id
        );
    }
}

#[test]
fn test_wca_timer_hold_1000ms_and_ao5_dnf_rules() {
    assert_eq!(HOLD_THRESHOLD_MS, 1000);

    let mut timer = TimerMachine::new(TimerStartMode::Hold);
    assert_eq!(timer.phase(), TimerPhase::Idle);

    // Hold for 999 ms then release -> returns to Idle (does not start)
    assert_eq!(
        timer.press(1_000),
        TimerPhase::Holding {
            started_at_ms: 1_000
        }
    );
    assert_eq!(
        timer.tick(1_999),
        TimerPhase::Holding {
            started_at_ms: 1_000
        }
    );
    assert_eq!(timer.release(1_999), TimerPhase::Idle);

    // Hold for 1000 ms -> enters Ready, release -> enters Running
    assert_eq!(
        timer.press(5_000),
        TimerPhase::Holding {
            started_at_ms: 5_000
        }
    );
    assert_eq!(timer.tick(6_000), TimerPhase::Ready);
    assert_eq!(
        timer.release(6_025),
        TimerPhase::Running {
            started_at_ms: 6_025
        }
    );

    // Press while running -> Stopped, subsequent release keeps Stopped
    assert_eq!(
        timer.press(14_275),
        TimerPhase::Stopped { elapsed_ms: 8_250 }
    );
    assert_eq!(
        timer.release(14_300),
        TimerPhase::Stopped { elapsed_ms: 8_250 }
    );

    // Direct release at >= 1000 ms without prior tick also starts running
    timer.reset();
    assert_eq!(timer.phase(), TimerPhase::Idle);
    timer.press(100);
    assert_eq!(
        timer.release(1_100),
        TimerPhase::Running {
            started_at_ms: 1_100
        }
    );

    // Instant tap mode starts immediately on press and stops on next press
    let mut instant = TimerMachine::new(TimerStartMode::Instant);
    assert_eq!(
        instant.press(200),
        TimerPhase::Running { started_at_ms: 200 }
    );
    assert_eq!(
        instant.release(230),
        TimerPhase::Running { started_at_ms: 200 }
    );
    assert_eq!(
        instant.press(3_450),
        TimerPhase::Stopped { elapsed_ms: 3_250 }
    );
    assert_eq!(
        instant.release(3_480),
        TimerPhase::Stopped { elapsed_ms: 3_250 }
    );

    // WCA Ao5 / +2 / DNF rules
    let empty_stats = compute_timer_stats(&[]);
    assert_eq!(
        empty_stats,
        TimerStats {
            count: 0,
            best_ms: None,
            ao5_ms: None,
            ao12_ms: None,
            mean_ms: None,
        }
    );

    // +2 adds 2000 ms: [9000, 10000, 12000, 12000+2000=14000, 16000]
    // Trimmed middle 3: 10000 + 12000 + 14000 = 36000 -> Ao5 = 12000
    let solves_plus2 = vec![
        make_solve(10_000, SolvePenalty::Ok),
        make_solve(12_000, SolvePenalty::Plus2),
        make_solve(12_000, SolvePenalty::Ok),
        make_solve(16_000, SolvePenalty::Ok),
        make_solve(9_000, SolvePenalty::Ok),
    ];
    let stats_plus2 = compute_timer_stats(&solves_plus2);
    assert_eq!(stats_plus2.count, 5);
    assert_eq!(stats_plus2.best_ms, Some(9_000));
    assert_eq!(stats_plus2.mean_ms, Some(12_200));
    assert_eq!(stats_plus2.ao5_ms, Some(12_000));
    assert_eq!(stats_plus2.ao12_ms, None);

    // 1 DNF counts as slowest and is trimmed off: middle 3 still [10000, 12000, 14000]
    let solves_one_dnf = vec![
        make_solve(10_000, SolvePenalty::Ok),
        make_solve(12_000, SolvePenalty::Plus2),
        make_solve(12_000, SolvePenalty::Ok),
        make_solve(16_000, SolvePenalty::Dnf),
        make_solve(9_000, SolvePenalty::Ok),
    ];
    let stats_one_dnf = compute_timer_stats(&solves_one_dnf);
    assert_eq!(stats_one_dnf.ao5_ms, Some(12_000));
    assert_eq!(stats_one_dnf.best_ms, Some(9_000));

    // 2 DNFs make Ao5 = None (DNF)
    let solves_two_dnf = vec![
        make_solve(10_000, SolvePenalty::Ok),
        make_solve(12_000, SolvePenalty::Plus2),
        make_solve(12_000, SolvePenalty::Dnf),
        make_solve(16_000, SolvePenalty::Dnf),
        make_solve(9_000, SolvePenalty::Ok),
    ];
    let stats_two_dnf = compute_timer_stats(&solves_two_dnf);
    assert_eq!(stats_two_dnf.ao5_ms, None);

    // Ao12 with 1 DNF succeeds, with 2 DNFs -> None
    let mut solves_12: Vec<SolveRecord> = (0..12)
        .map(|i| make_solve(10_000 + i * 1_000, SolvePenalty::Ok))
        .collect();
    solves_12[11].penalty = SolvePenalty::Dnf;
    let stats_12_one_dnf = compute_timer_stats(&solves_12);
    // Remaining 10 after trimming lowest (10000) and highest (DNF): 11000..=20000 -> avg 15500
    assert_eq!(stats_12_one_dnf.ao12_ms, Some(15_500));

    solves_12[10].penalty = SolvePenalty::Dnf;
    let stats_12_two_dnf = compute_timer_stats(&solves_12);
    assert_eq!(stats_12_two_dnf.ao12_ms, None);
}

#[test]
fn test_scramble_generator_valid_and_no_consecutive_same_face() {
    let mut rng = StdRng::seed_from_u64(20261212);

    for mode in CubeMode::ALL {
        for _ in 0..50 {
            let scramble = generate_scramble(mode, &mut rng);
            let validated = validate_formula(&scramble, mode).unwrap_or_else(|e| {
                panic!("generated scramble '{scramble}' invalid for {mode}: {e}")
            });

            let count = validated.tokens.len();
            match mode {
                CubeMode::Cube2x2 => {
                    assert!((9..=11).contains(&count), "2x2 len={count}: {scramble}")
                }
                CubeMode::Cube3x3 => assert_eq!(count, 20, "3x3 len={count}: {scramble}"),
                CubeMode::Cube4x4 => assert_eq!(count, 40, "4x4 len={count}: {scramble}"),
            }

            let mut cube = CubeState::solved(mode);
            assert!(cube.apply_formula(&scramble).is_ok());

            for i in 1..validated.tokens.len() {
                let prev = move_face_base(&validated.tokens[i - 1]);
                let curr = move_face_base(&validated.tokens[i]);
                assert_ne!(
                    prev, curr,
                    "consecutive same face in {mode} scramble: {scramble}"
                );

                if i >= 2 {
                    let prev2 = move_face_base(&validated.tokens[i - 2]);
                    assert!(
                        !(axis_group(prev2) == axis_group(prev)
                            && axis_group(prev) == axis_group(curr)),
                        "redundant same-axis triple ({prev2} {prev} {curr}) in {mode}: {scramble}"
                    );
                }
            }
        }
    }
}

#[test]
fn test_local_solve_analyzer_computes_tps_and_phases() {
    let cross = "F2 R' D'";
    let f2l = "U R U' R' U' F' U F";
    let oll = "R U R' U R U2 R'";
    let pll = "R U R' U' R' F R2 U' R' U' R U R' F'";
    let solution = format!("{cross} {f2l} {oll} {pll}");
    let scramble = invert_formula(&solution, CubeMode::Cube3x3).unwrap();

    // 32 moves in 8000 ms -> 4.00 TPS
    let report = analyze_solve_local(&scramble, &solution, 8_000, 0);

    assert!(report.solved);
    assert_eq!(report.total_duration_ms, 8_000);
    assert_eq!(report.total_moves, 32);
    assert!((report.l2.overall_tps - 4.0).abs() < 1e-6);
    assert_eq!(report.l1.detected_cross_color, Some(FaceColor::D));
    assert_eq!(report.l1.phases.len(), 4);

    let cross_phase = report
        .l1
        .phases
        .iter()
        .find(|p| p.id == CfopPhaseId::Cross)
        .unwrap();
    let f2l_phase = report
        .l1
        .phases
        .iter()
        .find(|p| p.id == CfopPhaseId::F2l)
        .unwrap();
    let oll_phase = report
        .l1
        .phases
        .iter()
        .find(|p| p.id == CfopPhaseId::Oll)
        .unwrap();
    let pll_phase = report
        .l1
        .phases
        .iter()
        .find(|p| p.id == CfopPhaseId::Pll)
        .unwrap();

    assert_eq!(cross_phase.move_count, 3);
    assert_eq!(f2l_phase.move_count, 8);
    assert_eq!(oll_phase.move_count, 7);
    assert_eq!(pll_phase.move_count, 14);
    assert!(f2l_phase.tps > 0.0);
    assert!(!report.l3.summary.is_empty());
    assert!(!report.l3.optimization_tips.is_empty());
    assert!(!report.l3.targeted_drills.is_empty());

    // Verify L2 detects backtrack, unmerged same-face, and rotation mistakes
    let sloppy = "y R R' U U2 U' x";
    let sloppy_scramble = invert_formula(sloppy, CubeMode::Cube3x3).unwrap();
    let sloppy_report = analyze_solve_local(&sloppy_scramble, sloppy, 4_000, 400);
    assert_eq!(sloppy_report.l2.rotation_count, 2);
    assert!(sloppy_report.l2.backtrack_count >= 1);
    assert!(sloppy_report.l2.unmerged_same_face_count >= 1);
    assert!(sloppy_report.l2.excessive_auf_count >= 1);
    assert!(sloppy_report.l2.fluency_score < 100);
    assert_eq!(sloppy_report.l1.effective_pause_threshold_ms, 400);

    let zh_prompt = build_l1_l3_system_prompt(AppLocale::ZhCn);
    let en_prompt = build_l1_l3_system_prompt(AppLocale::EnUs);
    assert!(zh_prompt.contains("WCA"));
    assert!(zh_prompt.contains("l1Insight"));
    assert!(en_prompt.contains("WCA 3x3 speedcubing coach"));
    assert!(en_prompt.contains("l1Insight"));
}

#[test]
fn test_detailed_analyzer_timestamps_wr_and_llm_merge() {
    assert_eq!(format_timer_ms(Some(12_340), SolvePenalty::Ok), "12.34");
    assert_eq!(format_timer_ms(Some(65_430), SolvePenalty::Ok), "1:05.43");
    assert_eq!(format_timer_ms(Some(12_340), SolvePenalty::Plus2), "14.34+");
    assert_eq!(format_timer_ms(Some(12_340), SolvePenalty::Dnf), "DNF");
    assert_eq!(format_timer_ms(None, SolvePenalty::Ok), "--");

    let rolling = vec![
        make_solve(15_000, SolvePenalty::Ok),
        make_solve(10_000, SolvePenalty::Ok),
        make_solve(12_000, SolvePenalty::Ok),
        make_solve(12_000, SolvePenalty::Ok),
        make_solve(12_000, SolvePenalty::Ok),
        make_solve(18_000, SolvePenalty::Ok),
    ];
    assert_eq!(compute_best_ao5(&rolling), Some(12_000));

    // Analyze real world record (Max Park 3.13s with inspection x2 and PLL skip)
    let wrs = load_world_records();
    let max_wr = wrs
        .iter()
        .find(|w| w.id == "wr-max-park-313")
        .expect("wr-max-park-313 must exist");

    let mut timestamps = Vec::new();
    let move_count = sumo_core::expand_moves_for_mode(&max_wr.solution, CubeMode::Cube3x3)
        .unwrap()
        .len();
    for i in 0..move_count {
        let base_t = (i as u64 + 1) * 70;
        let extra = if i >= 12 { 800 } else { 0 };
        timestamps.push(base_t + extra);
    }
    let total_ms = *timestamps.last().unwrap();

    let report = analyze_solve_detailed(&SolveAnalysisInput {
        title: max_wr.title.clone(),
        scramble: max_wr.scramble.clone(),
        inspection: Some(max_wr.inspection.clone()),
        solution: max_wr.solution.clone(),
        total_duration_ms: total_ms,
        move_timestamps_ms: Some(timestamps),
        pause_threshold_mode: PauseThresholdMode::Auto,
        custom_pause_threshold_ms: None,
    });

    assert!(report.solved);
    assert_eq!(report.total_moves, move_count);
    assert_eq!(report.l1.timing_source, TimingSource::SmartCubeTimestamps);
    assert_eq!(report.l1.pause_count, 1);
    assert_eq!(report.l1.longest_pause_ms, 870);
    assert!(report.l2.execution_tps > report.l2.overall_tps);

    let pll_phase = report
        .l1
        .phases
        .iter()
        .find(|p| p.id == CfopPhaseId::Pll)
        .unwrap();
    assert_eq!(pll_phase.move_count, 1);
    assert_eq!(pll_phase.moves, vec!["U"]);
    assert_eq!(pll_phase.rating, PhaseRating::Excellent);

    // Pure PLL-skip (0 AUF moves after OLL) yields PhaseRating::Skipped
    let pll_skip_sol = "F2 R' D' U R U' R' U' F' U F R U R' U R U2 R'";
    let pll_skip_scr = invert_formula(pll_skip_sol, CubeMode::Cube3x3).unwrap();
    let skip_report = analyze_solve_local(&pll_skip_scr, pll_skip_sol, 4_500, 0);
    assert!(skip_report.solved);
    let skipped_pll = skip_report
        .l1
        .phases
        .iter()
        .find(|p| p.id == CfopPhaseId::Pll)
        .unwrap();
    assert_eq!(skipped_pll.rating, PhaseRating::Skipped);

    // Streaming preview extraction & LLM merge never alter L1/L2 numeric telemetry
    let partial = r#"{"l1Insight":"F2L 仅在转折处停顿一次","l2Insight":"净手速高达 12 TPS"#;
    let preview = extract_streaming_coaching_preview(partial);
    assert_eq!(preview.l1.as_deref(), Some("F2L 仅在转折处停顿一次"));
    assert_eq!(preview.l2.as_deref(), Some("净手速高达 12 TPS"));
    assert_eq!(preview.l3, None);

    let full_json = r#"{"l1Insight":"L1 点评","l2Insight":"L2 点评","l3Summary":"L3 总结","optimizationTips":[{"phase":"f2l","title":"减少停顿","detail":"提前预判下一组","impact":"high"}],"targetedDrills":[{"title":"Lookahead","targetModule":"F2L","reason":"单次长停顿","goal":"压低停顿"}]}"#;
    let merged = merge_external_llm_into_report(
        &report,
        full_json,
        ExternalLlmMeta {
            protocol: AiApiProtocol::OpenaiCompat,
            model: "deepseek-chat".to_string(),
            latency_ms: 420,
            thinking_depth: Some(AiThinkingDepth::Off),
            reasoning_content: None,
        },
    );

    assert!(merged.llm_meta.used_external_llm);
    assert_eq!(merged.l1.pause_count, report.l1.pause_count);
    assert_eq!(merged.l2.overall_tps, report.l2.overall_tps);
    assert_eq!(merged.l1.llm_insight.as_deref(), Some("L1 点评"));
    assert_eq!(merged.l3.summary, "L3 总结");

    let md = format_analysis_report_to_markdown(&merged);
    assert!(md.contains("deepseek-chat"));
    assert!(md.contains("L1 点评"));
    assert!(md.contains("L3 总结"));
    assert!(md.contains("（思考深度：off）"));

    // Streaming preview must not swallow subsequent string fields when an earlier field is null.
    let null_stream = r#"{"l1Insight":null,"l2Insight":"ok"}"#;
    let null_preview = extract_streaming_coaching_preview(null_stream);
    assert_eq!(null_preview.l1, None);
    assert_eq!(null_preview.l2.as_deref(), Some("ok"));
    assert_eq!(null_preview.l3, None);
    assert_eq!(null_preview.raw_fallback, None);

    let spaced_null_stream = r#"{"l1Insight": null, "l2Insight": "ready", "l3Summary": null}"#;
    let spaced_preview = extract_streaming_coaching_preview(spaced_null_stream);
    assert_eq!(spaced_preview.l1, None);
    assert_eq!(spaced_preview.l2.as_deref(), Some("ready"));
    assert_eq!(spaced_preview.l3, None);

    // Zero input duration with moves clamps to 100ms (0.10s) consistently in report & prompt payload.
    let zero_dur_report = analyze_solve_detailed(&SolveAnalysisInput {
        title: "Zero Duration".to_string(),
        scramble: "R U R' U'".to_string(),
        inspection: None,
        solution: "U R U' R'".to_string(),
        total_duration_ms: 0,
        move_timestamps_ms: None,
        pause_threshold_mode: PauseThresholdMode::Auto,
        custom_pause_threshold_ms: None,
    });
    assert_eq!(zero_dur_report.total_duration_ms, 100);
    assert!(zero_dur_report
        .llm_prompt_payload
        .contains("总耗时: 0.10s | 总步数: 4 STM"));

    // All AiThinkingDepth variants render lowercase in Markdown export.
    for (depth, expected) in [
        (AiThinkingDepth::Off, "（思考深度：off）"),
        (AiThinkingDepth::Low, "（思考深度：low）"),
        (AiThinkingDepth::Medium, "（思考深度：medium）"),
        (AiThinkingDepth::High, "（思考深度：high）"),
    ] {
        let with_depth = merge_external_llm_into_report(
            &report,
            full_json,
            ExternalLlmMeta {
                protocol: AiApiProtocol::OpenaiCompat,
                model: "deepseek-chat".to_string(),
                latency_ms: 150,
                thinking_depth: Some(depth),
                reasoning_content: None,
            },
        );
        let depth_md = format_analysis_report_to_markdown(&with_depth);
        assert!(
            depth_md.contains(expected),
            "expected '{expected}' in markdown:\n{depth_md}"
        );
    }
}
