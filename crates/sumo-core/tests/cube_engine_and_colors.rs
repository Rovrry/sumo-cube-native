use std::collections::HashSet;
use std::f32::consts::FRAC_PI_2;

use sumo_core::{
    build_color_palette, get_stage_goal_meta, get_valid_front_colors, invert_formula,
    is_cross_on_top_case, is_daisy_cross_case, is_sticker_visible_in_stage,
    remap_color_terms_in_text, remap_svg_to_palette, resolve_stage_mask_for_case, wca_color_def,
    AppLocale, CubeMode, CubeStageMask, CubeState, FaceColor, FaceDir, Quat, WcaColorId,
};

#[test]
fn test_sexy_move_order_six_on_2x2_3x3_4x4() {
    for mode in CubeMode::ALL {
        let mut cube = CubeState::solved(mode);
        assert!(cube.is_solved());

        for step in 0..6 {
            cube.apply_formula("R U R' U'").unwrap();
            if step < 5 {
                assert!(
                    !cube.is_solved(),
                    "cube {mode} should not be solved after {} sexy moves",
                    step + 1
                );
            }
        }
        assert!(
            cube.is_solved(),
            "cube {mode} must return to solved after 6 sexy moves"
        );
    }
}

#[test]
fn test_t_perm_and_inverse_restore_solved() {
    let t_perm = "R U R' U' R' F R2 U' R' U' R U R' F'";
    let inv_t_perm = invert_formula(t_perm, CubeMode::Cube3x3).unwrap();

    let mut cube = CubeState::solved(CubeMode::Cube3x3);
    cube.apply_formula(t_perm).unwrap();
    assert!(!cube.is_solved());

    // T-perm has order 2, and applying its explicit inverse must also restore solved.
    let mut cube_via_inv = cube.clone();
    cube_via_inv.apply_formula(&inv_t_perm).unwrap();
    assert!(cube_via_inv.is_solved());

    cube.apply_formula(t_perm).unwrap();
    assert!(cube.is_solved());
}

#[test]
fn test_4x4_oll_parity_double_restores_solved() {
    let parity = "Rw U2 x Rw U2 Rw U2 Rw' U2 Lw U2 Rw' U2 Rw U2 Rw' U2 Rw'";
    let mut cube = CubeState::solved(CubeMode::Cube4x4);
    assert_eq!(cube.cubies().len(), 64);

    cube.apply_formula(parity).unwrap();
    assert!(!cube.is_solved());

    cube.apply_formula(parity).unwrap();
    assert!(cube.is_solved());
}

#[test]
fn test_nxn_face_grid_chirality_and_4x4_alias_moves() {
    for mode in CubeMode::ALL {
        let n = mode.size() as usize;
        let mut cube = CubeState::solved(mode);
        cube.apply_move("R").unwrap();

        let u_grid = cube.face_grid(FaceColor::U);
        let f_grid = cube.face_grid(FaceColor::F);
        let d_grid = cube.face_grid(FaceColor::D);
        let b_grid = cube.face_grid(FaceColor::B);
        assert_eq!(u_grid.len(), n * n);

        // Standard R turn moves right column of F -> right column of U,
        // D -> F, B (left col, inverted) -> D, U -> B (left col, inverted).
        for row in 0..n {
            assert_eq!(u_grid[row * n + (n - 1)], FaceColor::F);
            assert_eq!(f_grid[row * n + (n - 1)], FaceColor::D);
            assert_eq!(d_grid[row * n + (n - 1)], FaceColor::B);
            assert_eq!(b_grid[row * n], FaceColor::U);
        }
    }

    // 4x4 alias move resolution (2R -> MR) & single-move validation boundaries
    let mut cube4 = CubeState::solved(CubeMode::Cube4x4);
    cube4.apply_move("2R").unwrap();
    assert!(!cube4.is_solved());
    cube4.apply_move("MR'").unwrap();
    assert!(cube4.is_solved());

    let mut cube2 = CubeState::solved(CubeMode::Cube2x2);
    assert!(cube2.apply_move("M").is_err());
    assert!(cube2.apply_move("R U").is_err());
    assert!(cube2.apply_move("").is_err());
}

#[test]
fn test_all_24_wca_orientations_right_handed() {
    let mut seen_orientations = HashSet::new();

    for bottom in WcaColorId::ALL {
        let fronts = get_valid_front_colors(bottom);
        assert_eq!(fronts.len(), 4);
        assert!(!fronts.contains(&bottom));
        assert!(!fronts.contains(&wca_color_def(bottom).opposite));

        for &front in fronts {
            let pal = build_color_palette(bottom, Some(front));
            assert_eq!(pal.bottom, bottom);
            assert_eq!(pal.top, wca_color_def(bottom).opposite);
            assert_eq!(pal.front, front);
            assert_eq!(pal.back, wca_color_def(front).opposite);
            assert_eq!(pal.left, wca_color_def(pal.right).opposite);

            let distinct: HashSet<WcaColorId> = FaceColor::ALL
                .into_iter()
                .map(|face| pal.color_id(face))
                .collect();
            assert_eq!(distinct.len(), 6);

            // Right-handed WCA chirality: v(Top) x v(Front) == v(Right), and dot orthogonality == 0
            let vt = wca_color_def(pal.top).vec;
            let vf = wca_color_def(pal.front).vec;
            let vr = wca_color_def(pal.right).vec;
            let cross = [
                vt[1] * vf[2] - vt[2] * vf[1],
                vt[2] * vf[0] - vt[0] * vf[2],
                vt[0] * vf[1] - vt[1] * vf[0],
            ];
            assert_eq!(cross, vr);
            assert_eq!(vt[0] * vf[0] + vt[1] * vf[1] + vt[2] * vf[2], 0);
            assert_eq!(vt[0] * vr[0] + vt[1] * vr[1] + vt[2] * vr[2], 0);
            assert_eq!(vf[0] * vr[0] + vf[1] * vr[1] + vf[2] * vr[2], 0);

            assert!(seen_orientations
                .insert((pal.top, pal.bottom, pal.front, pal.back, pal.right, pal.left)));
        }
    }
    assert_eq!(seen_orientations.len(), 24);

    // Verify atomic SVG and text color remapping (no double-swap, UTF-8 safe, protected Chinese words intact)
    let yellow_pal = build_color_palette(WcaColorId::Yellow, Some(WcaColorId::Green));
    let svg = "<svg><rect fill=\"#FACC15\"/><rect fill=\"#F8FAFC\"/><rect fill=\"#525E70\"/></svg>";
    assert_eq!(
        remap_svg_to_palette(svg, &yellow_pal),
        "<svg><rect fill=\"#F8FAFC\"/><rect fill=\"#FACC15\"/><rect fill=\"#525E70\"/></svg>"
    );
    let svg_utf8 = "<svg><title>#1红色</title><rect fill=\"#FACC15\"/></svg>";
    assert_eq!(
        remap_svg_to_palette(svg_utf8, &yellow_pal),
        "<svg><title>#1红色</title><rect fill=\"#F8FAFC\"/></svg>"
    );
    let zh = "角块白朝右、顶面仅中心黄（支持蓝牙与空白模板）";
    assert_eq!(
        remap_color_terms_in_text(zh, &yellow_pal, AppLocale::ZhCn),
        "角块黄朝右、顶面仅中心白（支持蓝牙与空白模板）"
    );
    let blue_pal = build_color_palette(WcaColorId::Blue, Some(WcaColorId::White));
    assert_eq!(
        remap_color_terms_in_text("White bottom with Yellow top", &blue_pal, AppLocale::EnUs),
        "Blue bottom with Green top"
    );
}

#[test]
fn test_stage_mask_resolution_and_cubie_visibility() {
    assert_eq!(
        resolve_stage_mask_for_case(Some("LBL-105"), None, None, CubeMode::Cube3x3),
        CubeStageMask::CrossDaisy
    );
    assert_eq!(
        resolve_stage_mask_for_case(Some("OLL-21"), None, None, CubeMode::Cube3x3),
        CubeStageMask::Oll
    );
    assert_eq!(
        resolve_stage_mask_for_case(Some("ROUX-CMLL-01"), None, None, CubeMode::Cube3x3),
        CubeStageMask::RouxCmll
    );
    for code in [
        "ROUX-B01", "ROUX-B02", "ROUX-B03", "ROUX-B04", "ROUX-B05", "ROUX-B06",
    ] {
        assert_eq!(
            resolve_stage_mask_for_case(Some(code), None, None, CubeMode::Cube3x3),
            CubeStageMask::RouxBlocks,
            "code {code} must resolve to RouxBlocks"
        );
        let pk = format!("roux3x3:{code}");
        assert_eq!(
            resolve_stage_mask_for_case(None, Some(&pk), None, CubeMode::Cube3x3),
            CubeStageMask::RouxBlocks,
            "preset_key {pk} must resolve to RouxBlocks"
        );
    }
    assert_eq!(
        resolve_stage_mask_for_case(None, Some("cfop3x3:F2L-01"), None, CubeMode::Cube3x3),
        CubeStageMask::F2l
    );

    let cube3 = CubeState::solved(CubeMode::Cube3x3);
    assert_eq!(cube3.cubies().len(), 27);

    // In F2L stage: top-layer corner/edge U stickers are invisible, bottom-layer cubies are visible,
    // and top center remains visible.
    let top_corner = cube3.cubie_at(1, 1, 1).unwrap();
    let top_edge = cube3.cubie_at(0, 1, 1).unwrap();
    let top_center = cube3.cubie_at(0, 1, 0).unwrap();
    let bottom_corner = cube3.cubie_at(1, -1, 1).unwrap();

    assert!(!is_sticker_visible_in_stage(
        top_corner,
        FaceColor::U,
        CubeMode::Cube3x3,
        CubeStageMask::F2l
    ));
    assert!(!is_sticker_visible_in_stage(
        top_edge,
        FaceColor::U,
        CubeMode::Cube3x3,
        CubeStageMask::F2l
    ));
    assert!(is_sticker_visible_in_stage(
        top_center,
        FaceColor::U,
        CubeMode::Cube3x3,
        CubeStageMask::F2l
    ));
    assert!(is_sticker_visible_in_stage(
        bottom_corner,
        FaceColor::D,
        CubeMode::Cube3x3,
        CubeStageMask::F2l
    ));

    // Verify exact sticker counts per stage on 3x3
    let count_visible = |stage: CubeStageMask| -> usize {
        cube3
            .cubies()
            .iter()
            .flat_map(|c| {
                FaceDir::ALL.into_iter().filter_map(move |dir| {
                    c.stickers[dir.index()].filter(|&col| {
                        is_sticker_visible_in_stage(c, col, CubeMode::Cube3x3, stage)
                    })
                })
            })
            .count()
    };
    assert_eq!(count_visible(CubeStageMask::CrossTop), 14);
    assert_eq!(count_visible(CubeStageMask::CrossDaisy), 14);
    assert_eq!(count_visible(CubeStageMask::FirstLayer), 26);
    assert_eq!(count_visible(CubeStageMask::F2l), 34);
    assert_eq!(count_visible(CubeStageMask::EoCross), 38);
    assert_eq!(count_visible(CubeStageMask::Oll), 42);
    assert_eq!(count_visible(CubeStageMask::CornersPerm), 50);
    assert_eq!(count_visible(CubeStageMask::Full), 54);

    // 2x2 and 4x4 stage visibility also handles half-step integer coordinates seamlessly
    let cube2 = CubeState::solved(CubeMode::Cube2x2);
    assert_eq!(cube2.cubies().len(), 8);
    let c2_top = cube2.cubie_at(1, 1, 1).unwrap();
    let c2_bot = cube2.cubie_at(1, -1, 1).unwrap();
    assert!(is_sticker_visible_in_stage(
        c2_top,
        FaceColor::U,
        CubeMode::Cube2x2,
        CubeStageMask::Oll
    ));
    assert!(!is_sticker_visible_in_stage(
        c2_top,
        FaceColor::F,
        CubeMode::Cube2x2,
        CubeStageMask::Oll
    ));
    assert!(is_sticker_visible_in_stage(
        c2_bot,
        FaceColor::F,
        CubeMode::Cube2x2,
        CubeStageMask::FirstLayer
    ));

    let cube4 = CubeState::solved(CubeMode::Cube4x4);
    let c4_top_center = cube4.cubie_at(1, 3, 1).unwrap();
    let c4_top_wing = cube4.cubie_at(1, 3, 3).unwrap();
    let c4_bot_corner = cube4.cubie_at(3, -3, 3).unwrap();
    assert!(is_sticker_visible_in_stage(
        c4_top_center,
        FaceColor::U,
        CubeMode::Cube4x4,
        CubeStageMask::F2l
    ));
    assert!(!is_sticker_visible_in_stage(
        c4_top_wing,
        FaceColor::U,
        CubeMode::Cube4x4,
        CubeStageMask::F2l
    ));
    assert!(is_sticker_visible_in_stage(
        c4_top_wing,
        FaceColor::U,
        CubeMode::Cube4x4,
        CubeStageMask::Oll
    ));
    assert!(!is_sticker_visible_in_stage(
        c4_top_wing,
        FaceColor::F,
        CubeMode::Cube4x4,
        CubeStageMask::Oll
    ));
    assert!(is_sticker_visible_in_stage(
        c4_bot_corner,
        FaceColor::D,
        CubeMode::Cube4x4,
        CubeStageMask::F2l
    ));
}

#[test]
fn test_quaternion_slerp_and_rotate_unit_norm() {
    let q_y90 = Quat::from_axis_angle([0.0, 1.0, 0.0], FRAC_PI_2);
    let rotated = q_y90.rotate_vec3([1.0, 0.0, 0.0]);
    assert!((rotated[0] - 0.0).abs() < 1e-5);
    assert!((rotated[1] - 0.0).abs() < 1e-5);
    assert!((rotated[2] - (-1.0)).abs() < 1e-5);

    // Double-cover antipodal SLERP alignment (q vs -q) stays shortest-arc
    let a = Quat::from_axis_angle([0.0, 1.0, 0.0], 0.4);
    let neg_a = Quat {
        w: -a.w,
        x: -a.x,
        y: -a.y,
        z: -a.z,
    };
    let mid = a.slerp(neg_a, 0.5);
    let norm = (mid.w * mid.w + mid.x * mid.x + mid.y * mid.y + mid.z * mid.z).sqrt();
    assert!((norm - 1.0).abs() < 1e-5);
    assert!(a.angle_between(mid) < 1e-5);

    // Conjugate inverse property and YXZ Euler round-trip
    let prod = a.conjugate().multiply(a).normalize();
    assert!(prod.angle_between(Quat::IDENTITY) < 1e-5);

    let yaw = -0.58_f32;
    let pitch = 0.46_f32;
    let roll = 0.31_f32;
    let q_cam = Quat::from_yaw_pitch_roll(yaw, pitch, roll);
    let euler = q_cam.to_euler_yxz();
    assert!((euler.yaw - yaw).abs() < 1e-5);
    assert!((euler.pitch - pitch).abs() < 1e-5);
    assert!((euler.roll - roll).abs() < 1e-5);

    // 360-degree vertical trackball drag has no gimbal-lock clamp wall
    let mut q_drag = Quat::IDENTITY;
    let steps = 36;
    let dy_per_step = std::f32::consts::PI / (steps as f32) / 0.01;
    for _ in 0..steps {
        q_drag = q_drag.apply_screen_trackball_drag(0.0, dy_per_step, 0.01);
    }
    let flipped_up = q_drag.rotate_vec3([0.0, 1.0, 0.0]);
    assert!((flipped_up[1] - (-1.0)).abs() < 1e-4);

    // DeviceOrientation 360-degree continuous sweep
    let mut prev = Quat::from_device_orientation(0.0, 0.0, 0.0);
    for deg in (5..=360).step_by(5) {
        let next = Quat::from_device_orientation(0.0, deg as f32, 0.0);
        let delta = prev.angle_between(next);
        assert!(delta.is_finite());
        assert!((delta - 5.0_f32.to_radians()).abs() < 1e-3);
        prev = next;
    }
}

#[test]
fn test_4x4_parity_grid_proofs_and_wide_case_normalization() {
    // 4x4 Pure OLL parity flips ONLY the UF dedge: U[3][1..2] <-> F[0][1..2]
    let pure_oll = "Rw U2 x Rw U2 Rw U2 Rw' U2 Lw U2 Rw' U2 Rw U2 Rw' U2 Rw'";
    let case4 = CubeState::from_algorithm_case(pure_oll, CubeMode::Cube4x4, false).unwrap();
    let u = case4.face_grid(FaceColor::U);
    let f = case4.face_grid(FaceColor::F);
    let d = case4.face_grid(FaceColor::D);
    assert_eq!((u[3 * 4 + 1], u[3 * 4 + 2]), (FaceColor::F, FaceColor::F));
    assert_eq!((f[1], f[2]), (FaceColor::U, FaceColor::U));
    assert_eq!(u[4 + 1], FaceColor::U);
    assert_eq!(u[2 * 4 + 2], FaceColor::U);
    assert!(d.into_iter().all(|c| c == FaceColor::D));

    // 3x3 wide/slice OLL 28 from_algorithm_case + forward solves back cleanly
    let oll28 = "r U R' U' M U R U' R'";
    let mut case3 = CubeState::from_algorithm_case(oll28, CubeMode::Cube3x3, true).unwrap();
    assert!(!case3.is_solved());
    case3.apply_formula(oll28).unwrap();
    assert!(case3.is_solved());

    // Palette upside-down flip + case helpers
    let canonical = build_color_palette(WcaColorId::White, Some(WcaColorId::Green));
    let flipped = canonical.flip_upside_down();
    assert_eq!(flipped.top, WcaColorId::White);
    assert_eq!(flipped.bottom, WcaColorId::Yellow);
    assert_eq!(flipped.front, WcaColorId::Green);
    assert_eq!(flipped.right, WcaColorId::Red);

    assert!(is_cross_on_top_case(Some("LBL-101"), None));
    assert!(!is_cross_on_top_case(Some("LBL-105"), None));
    assert!(is_daisy_cross_case(None, Some("cfop3x3:LBL-105")));
    assert!(get_stage_goal_meta(CubeStageMask::CrossTop)
        .zh
        .contains("底面十字"));

    // apply_move handles curly apostrophe consistently with apply_formula and rejects parens/multi-move.
    let mut curly_move_cube = CubeState::solved(CubeMode::Cube3x3);
    curly_move_cube.apply_move("R’").unwrap();
    curly_move_cube.apply_move("R").unwrap();
    assert!(curly_move_cube.is_solved());

    let mut cube4_prime2 = CubeState::solved(CubeMode::Cube4x4);
    cube4_prime2.apply_move("2R'2").unwrap();
    cube4_prime2.apply_move("MR2").unwrap();
    assert!(cube4_prime2.is_solved());

    assert!(curly_move_cube.apply_move("(R)").is_err());
    assert!(curly_move_cube.apply_move("2").is_err());
    assert!(curly_move_cube.apply_move("RU").is_err());
}
