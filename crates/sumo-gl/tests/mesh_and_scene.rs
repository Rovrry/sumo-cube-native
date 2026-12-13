use std::f32::consts::FRAC_PI_2;

use sumo_core::{build_color_palette, CubeMode, CubeStageMask, FaceColor, Quat, WcaColorId};
use sumo_gl::{
    build_arrow_mesh, build_florian_cubie_mesh, build_ring_mesh, build_sphere_mesh,
    build_sticker_mesh, build_strut_mesh, ease_maglev_snap, MaglevSceneState, MaglevViewMode, Mat4,
    MeshData,
};

fn assert_mesh_valid(name: &str, mesh: &MeshData) {
    assert!(
        !mesh.vertices.is_empty(),
        "{name} mesh must have non-empty vertices"
    );
    assert!(
        !mesh.indices.is_empty(),
        "{name} mesh must have non-empty indices"
    );
    assert_eq!(
        mesh.indices.len() % 3,
        0,
        "{name} mesh indices must form complete triangles"
    );

    let vcount = mesh.vertices.len() as u32;
    for (idx_pos, &idx) in mesh.indices.iter().enumerate() {
        assert!(
            idx < vcount,
            "{name} index[{idx_pos}]={idx} out of bounds (vertices={vcount})"
        );
    }

    for (v_idx, v) in mesh.vertices.iter().enumerate() {
        assert!(
            v.pos.iter().all(|c| c.is_finite()),
            "{name} vertex[{v_idx}] pos contains non-finite value: {:?}",
            v.pos
        );
        assert!(
            v.normal.iter().all(|c| c.is_finite()),
            "{name} vertex[{v_idx}] normal contains non-finite value: {:?}",
            v.normal
        );
        let len =
            (v.normal[0] * v.normal[0] + v.normal[1] * v.normal[1] + v.normal[2] * v.normal[2])
                .sqrt();
        assert!(
            (len - 1.0).abs() < 1e-3,
            "{name} vertex[{v_idx}] normal length expected ~1.0, got {len}"
        );
    }

    // Verify outward CCW triangle winding matches vertex normals
    let (tris, remainder) = mesh.indices.as_chunks::<3>();
    assert!(remainder.is_empty());
    for (tri_idx, tri) in tris.iter().enumerate() {
        let a = mesh.vertices[tri[0] as usize];
        let b = mesh.vertices[tri[1] as usize];
        let c = mesh.vertices[tri[2] as usize];
        let ab = [
            b.pos[0] - a.pos[0],
            b.pos[1] - a.pos[1],
            b.pos[2] - a.pos[2],
        ];
        let ac = [
            c.pos[0] - a.pos[0],
            c.pos[1] - a.pos[1],
            c.pos[2] - a.pos[2],
        ];
        let face_n = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        let avg_n = [
            a.normal[0] + b.normal[0] + c.normal[0],
            a.normal[1] + b.normal[1] + c.normal[1],
            a.normal[2] + b.normal[2] + c.normal[2],
        ];
        let dot = face_n[0] * avg_n[0] + face_n[1] * avg_n[1] + face_n[2] * avg_n[2];
        assert!(
            dot > 0.0,
            "{name} triangle[{tri_idx}] has inverted or zero-area winding (dot={dot})"
        );
    }
}

#[test]
fn test_meshes_have_valid_indices_and_unit_normals() {
    assert_mesh_valid("cubie", &build_florian_cubie_mesh());
    assert_mesh_valid("sticker", &build_sticker_mesh());
    assert_mesh_valid("sphere", &build_sphere_mesh(16, 24));
    assert_mesh_valid("ring", &build_ring_mesh(0.25, 0.035, 24));
    assert_mesh_valid("strut", &build_strut_mesh());
    assert_mesh_valid("arrow", &build_arrow_mesh());
}

#[test]
fn test_ease_maglev_snap_bounds_and_monotonic() {
    assert!((ease_maglev_snap(0.0) - 0.0).abs() < 1e-6);
    assert!((ease_maglev_snap(1.0) - 1.0).abs() < 1e-6);
    assert!((ease_maglev_snap(-0.5) - 0.0).abs() < 1e-6);
    assert!((ease_maglev_snap(1.5) - 1.0).abs() < 1e-6);

    assert!(ease_maglev_snap(0.5) > 0.4);
    assert!(ease_maglev_snap(0.85) > 0.92);

    let mut prev = ease_maglev_snap(0.0);
    for step in 1..=200 {
        let t = step as f32 / 200.0;
        let cur = ease_maglev_snap(t);
        assert!(
            cur >= prev - 1e-6,
            "ease_maglev_snap must be monotonic non-decreasing at t={t}: {cur} < {prev}"
        );
        prev = cur;
    }
}

#[test]
fn test_scene_instance_counts_for_2x2_3x3_4x4() {
    let cases = [
        (CubeMode::Cube2x2, 8usize, 24usize),
        (CubeMode::Cube3x3, 27usize, 54usize),
        (CubeMode::Cube4x4, 64usize, 96usize),
    ];

    for (mode, expected_cubies, expected_stickers) in cases {
        let scene = MaglevSceneState::new(mode);
        assert_eq!(scene.mode(), mode);
        assert_eq!(scene.cube_state().cubies().len(), expected_cubies);

        let batches = scene.build_draw_batches();
        assert_eq!(batches.opaque_cubies.len(), expected_cubies);
        assert_eq!(batches.opaque_stickers.len(), expected_stickers);
        assert!(batches.translucent_cubies.is_empty());
        assert!(batches.translucent_stickers.is_empty());

        // Ball-core hub (+ 8 golden corner magnet nodes) + 12 dual MagLev rings + 8+ corner struts
        assert!(!batches.opaque_spheres.is_empty());
        assert_eq!(batches.opaque_rings.len(), 12);
        assert!(batches.opaque_struts.len() >= 8);
    }
}

#[test]
fn test_scene_animation_converges_and_stops_idle() {
    let mut scene = MaglevSceneState::new(CubeMode::Cube3x3);
    scene.set_algorithm(CubeMode::Cube3x3, "R U R' U'");

    assert_eq!(scene.total_steps(), 4);
    assert_eq!(scene.current_step(), 0);
    assert!(!scene.is_animating());
    assert!(!scene.is_playing());
    assert!(!scene.cube_state().is_solved());

    scene.play();
    assert!(scene.is_playing());
    assert!(scene.is_animating());

    let mut ticks = 0usize;
    let mut saw_active_arrow = false;
    while scene.tick(16.0) {
        ticks += 1;
        let batches = scene.build_draw_batches();
        if !batches.opaque_arrows.is_empty() {
            saw_active_arrow = true;
        }
        assert!(ticks < 2000, "animation must converge within finite ticks");
    }

    assert!(saw_active_arrow);
    assert!(ticks > 10);
    assert_eq!(scene.current_step(), scene.total_steps());
    assert!(!scene.is_animating());
    assert!(!scene.is_playing());
    assert!(scene.cube_state().is_solved());

    // Strict 0% idle CPU guarantee: subsequent ticks stay false and idle
    assert!(!scene.tick(16.0));
    assert!(!scene.tick(16.0));
    assert!(scene.build_draw_batches().opaque_arrows.is_empty());
}

#[test]
fn test_stage_mask_and_xray_batches() {
    let mut scene = MaglevSceneState::new(CubeMode::Cube3x3);
    scene.set_stage_mask(CubeStageMask::F2l);
    scene.set_view_mode(MaglevViewMode::XRay);

    let batches = scene.build_draw_batches();
    assert!(batches.opaque_cubies.is_empty());
    assert!(batches.opaque_stickers.is_empty());
    assert_eq!(batches.translucent_cubies.len(), 27);
    assert_eq!(batches.translucent_stickers.len(), 54);

    // Core hardware stays opaque in X-Ray mode while outer shells are translucent (alpha < 0.5)
    assert!(!batches.opaque_spheres.is_empty());
    assert_eq!(batches.opaque_rings.len(), 12);
    assert!(batches.opaque_struts.len() >= 8);
    assert!(batches
        .opaque_spheres
        .iter()
        .all(|s| (s.color_rgba[3] - 1.0).abs() < 1e-5));
    assert!(batches
        .opaque_rings
        .iter()
        .all(|r| (r.color_rgba[3] - 1.0).abs() < 1e-5));
    assert!(batches
        .translucent_cubies
        .iter()
        .all(|c| c.color_rgba[3] > 0.0 && c.color_rgba[3] < 0.5));
    assert!(batches
        .translucent_stickers
        .iter()
        .all(|s| s.color_rgba[3] > 0.0 && s.color_rgba[3] < 0.5));

    // In Solid mode with F2L mask, irrelevant top-layer stickers are matte slate gray (uv_gloss == 0.0)
    // and desaturated (max-min RGB diff small), whereas bottom-layer stickers retain vivid colors.
    scene.set_view_mode(MaglevViewMode::Solid);
    let palette = build_color_palette(WcaColorId::White, Some(WcaColorId::Green));
    let bottom_rgb = palette.rgb(FaceColor::D);
    scene.set_palette(palette);
    let solid = scene.build_draw_batches();
    assert_eq!(solid.opaque_stickers.len(), 54);
    assert!(solid.opaque_stickers.iter().any(|s| {
        s.uv_gloss > 0.5
            && (s.color_rgba[0] - f32::from(bottom_rgb[0]) / 255.0).abs() < 1e-4
            && (s.color_rgba[1] - f32::from(bottom_rgb[1]) / 255.0).abs() < 1e-4
            && (s.color_rgba[2] - f32::from(bottom_rgb[2]) / 255.0).abs() < 1e-4
    }));
    let masked_count = solid
        .opaque_stickers
        .iter()
        .filter(|s| {
            let max_c = s.color_rgba[0].max(s.color_rgba[1]).max(s.color_rgba[2]);
            let min_c = s.color_rgba[0].min(s.color_rgba[1]).min(s.color_rgba[2]);
            s.uv_gloss == 0.0 && (max_c - min_c) < 0.2
        })
        .count();
    let vivid_count = solid
        .opaque_stickers
        .iter()
        .filter(|s| s.uv_gloss > 0.5)
        .count();
    // 3x3 F2L hides 20 non-center top-layer stickers (4 corners * 3 + 4 edges * 2)
    assert_eq!(masked_count, 20);
    assert_eq!(vivid_count, 34);
}

#[test]
fn test_math_mat4_and_camera_controls() {
    let id = Mat4::identity();
    let t = Mat4::from_translation([1.0, 2.0, 3.0]);
    let s = Mat4::from_scale([2.0, 3.0, 4.0]);
    assert_eq!(id.mul(t), t);
    let ts = t.mul(s);
    assert_eq!(ts.0[0], 2.0);
    assert_eq!(ts.0[5], 3.0);
    assert_eq!(ts.0[10], 4.0);
    assert_eq!(ts.0[12], 1.0);
    assert_eq!(ts.0[13], 2.0);
    assert_eq!(ts.0[14], 3.0);

    let rot = Mat4::from_quat(Quat::from_axis_angle([0.0, 0.0, 1.0], FRAC_PI_2));
    assert!((rot.0[0] - 0.0).abs() < 1e-5);
    assert!((rot.0[1] - 1.0).abs() < 1e-5);
    assert!((rot.0[4] + 1.0).abs() < 1e-5);
    assert!((rot.0[5] - 0.0).abs() < 1e-5);

    let look = Mat4::look_at([0.0, 0.0, 5.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    assert!((look.0[14] + 5.0).abs() < 1e-5);

    let proj = Mat4::perspective(0.7, 16.0 / 9.0, 0.1, 100.0);
    assert!(proj.0.iter().all(|v| v.is_finite()));

    let mut scene = MaglevSceneState::new(CubeMode::Cube3x3);
    let initial_eye = scene.camera_eye();
    scene.drag_rotate(40.0, -25.0);
    scene.zoom_by(0.4);
    let moved_eye = scene.camera_eye();
    assert!(
        (initial_eye[0] - moved_eye[0]).abs() > 1e-2
            || (initial_eye[1] - moved_eye[1]).abs() > 1e-2
            || (initial_eye[2] - moved_eye[2]).abs() > 1e-2
    );

    let vp = scene.view_proj_matrix(16.0 / 9.0);
    assert!(vp.0.iter().all(|v| v.is_finite()));

    scene.reset_view_animated();
    assert!(scene.is_animating());
    let mut reset_ticks = 0;
    while scene.tick(16.0) {
        reset_ticks += 1;
        assert!(reset_ticks < 200);
    }
    assert!(!scene.is_animating());
    let reset_eye = scene.camera_eye();
    for i in 0..3 {
        assert!((reset_eye[i] - initial_eye[i]).abs() < 1e-3);
    }
}

#[test]
fn test_step_navigation_seek_and_4x4_moves() {
    let mut scene = MaglevSceneState::new(CubeMode::Cube4x4);
    scene.set_algorithm(CubeMode::Cube4x4, "Rw U2 2R' F");
    scene.set_speed(2.0);
    assert_eq!(scene.total_steps(), 4);
    assert!(!scene.cube_state().is_solved());

    scene.step_forward();
    assert!(scene.is_animating());
    while scene.tick(16.0) {}
    assert_eq!(scene.current_step(), 1);
    assert!(!scene.is_animating());

    scene.step_backward();
    assert!(scene.is_animating());
    while scene.tick(16.0) {}
    assert_eq!(scene.current_step(), 0);
    assert!(!scene.is_animating());

    scene.seek_step(4);
    assert_eq!(scene.current_step(), 4);
    assert!(scene.cube_state().is_solved());
    assert!(!scene.is_animating());
}

#[test]
fn test_pause_empty_invalid_and_repeated_formula_edge_cases() {
    // Repeated parenthesized formula on 2x2
    let mut scene = MaglevSceneState::new(CubeMode::Cube2x2);
    scene.set_algorithm(CubeMode::Cube2x2, "(R U R' U')2");
    assert_eq!(scene.total_steps(), 8);
    assert!(!scene.cube_state().is_solved());

    // Pause mid-turn: finishes current move cleanly and becomes idle
    scene.play();
    assert!(scene.tick(100.0));
    scene.pause();
    assert!(!scene.is_playing());
    while scene.tick(16.0) {}
    assert_eq!(scene.current_step(), 1);
    assert!(!scene.is_animating());
    assert!(!scene.tick(16.0));

    // Resume to end -> solved & idle
    scene.play();
    while scene.tick(16.0) {}
    assert_eq!(scene.current_step(), 8);
    assert!(scene.cube_state().is_solved());
    assert!(!scene.is_animating());

    // Empty and invalid formulas degrade safely without panic or idle spinning
    scene.set_algorithm(CubeMode::Cube3x3, "");
    assert_eq!(scene.total_steps(), 0);
    assert!(scene.cube_state().is_solved());
    scene.play();
    assert!(!scene.is_playing());
    assert!(!scene.is_animating());
    assert!(!scene.tick(16.0));

    scene.set_algorithm(CubeMode::Cube3x3, "INVALID_TOKEN");
    assert_eq!(scene.total_steps(), 0);
    assert!(scene.cube_state().is_solved());
    assert!(!scene.is_animating());

    // Verify zero-copy bytemuck GPU upload layout
    let mesh = build_florian_cubie_mesh();
    let v_bytes: &[u8] = bytemuck::cast_slice(&mesh.vertices);
    assert_eq!(v_bytes.len(), mesh.vertices.len() * 24);
    let batches = scene.build_draw_batches();
    let i_bytes: &[u8] = bytemuck::cast_slice(&batches.opaque_cubies);
    assert_eq!(i_bytes.len(), batches.opaque_cubies.len() * 84);
}
