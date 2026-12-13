use std::mem::{offset_of, size_of};

use sumo_gl::{
    build_shader_source, detect_shader_profile, flip_rgba_vertically, sort_instances_back_to_front,
    DrawInstance, GlShaderProfile, Mat4, CUBIE_FRAG_BODY, CUBIE_VERT_BODY,
};

#[test]
fn test_detect_shader_profile_desktop_and_gles() {
    assert_eq!(
        detect_shader_profile("OpenGL ES 3.2 Mesa 25.0", false),
        GlShaderProfile::Es300
    );
    assert_eq!(
        detect_shader_profile("Mesa 25.0", true),
        GlShaderProfile::Es300
    );
    assert_eq!(
        detect_shader_profile("WebGL 2.0 (OpenGL ES 3.0 Chromium)", false),
        GlShaderProfile::Es300
    );
    assert_eq!(
        detect_shader_profile("4.6 (Core Profile) Mesa 25.0", false),
        GlShaderProfile::Desktop330
    );
    assert_eq!(
        detect_shader_profile("3.3.0 NVIDIA 550.90", false),
        GlShaderProfile::Desktop330
    );
}

#[test]
fn test_shader_sources_valid_headers_for_both_profiles() {
    assert!(
        !CUBIE_VERT_BODY.contains("#version"),
        "vertex shader body must not hardcode a #version directive"
    );
    assert!(
        !CUBIE_FRAG_BODY.contains("#version"),
        "fragment shader body must not hardcode a #version directive"
    );

    let es_frag = build_shader_source(GlShaderProfile::Es300, CUBIE_FRAG_BODY, true);
    let mut es_frag_lines = es_frag.lines();
    assert_eq!(es_frag_lines.next(), Some("#version 300 es"));
    assert!(
        es_frag.contains("precision highp float;"),
        "GLES 3.0 fragment shader must declare precision highp float"
    );
    assert_eq!(es_frag.matches("#version").count(), 1);

    let es_vert = build_shader_source(GlShaderProfile::Es300, CUBIE_VERT_BODY, false);
    assert_eq!(es_vert.lines().next(), Some("#version 300 es"));
    assert!(es_vert.contains("precision highp float;"));
    assert_eq!(es_vert.matches("#version").count(), 1);

    let gl_vert = build_shader_source(GlShaderProfile::Desktop330, CUBIE_VERT_BODY, false);
    assert_eq!(gl_vert.lines().next(), Some("#version 330 core"));
    assert_eq!(gl_vert.matches("#version").count(), 1);

    let gl_frag = build_shader_source(GlShaderProfile::Desktop330, CUBIE_FRAG_BODY, true);
    assert_eq!(gl_frag.lines().next(), Some("#version 330 core"));
    assert_eq!(gl_frag.matches("#version").count(), 1);

    // Stripping any accidental leading #version directive prevents duplicate headers
    let dirty = "#version 450 core\nvoid main() {}";
    let cleaned = build_shader_source(GlShaderProfile::Desktop330, dirty, false);
    assert_eq!(cleaned.lines().next(), Some("#version 330 core"));
    assert_eq!(cleaned.matches("#version").count(), 1);
}

#[test]
fn test_flip_rgba_vertically_reverses_rows_losslessly() {
    // 2x3 RGBA buffer (2 pixels wide * 3 rows = 24 bytes)
    let row0 = [10, 11, 12, 255, 20, 21, 22, 255];
    let row1 = [30, 31, 32, 255, 40, 41, 42, 255];
    let row2 = [50, 51, 52, 255, 60, 61, 62, 255];

    let mut pixels = Vec::with_capacity(24);
    pixels.extend_from_slice(&row0);
    pixels.extend_from_slice(&row1);
    pixels.extend_from_slice(&row2);
    let original = pixels.clone();

    flip_rgba_vertically(&mut pixels, 2, 3);
    assert_eq!(&pixels[0..8], &row2);
    assert_eq!(&pixels[8..16], &row1);
    assert_eq!(&pixels[16..24], &row0);

    // Flipping twice restores the exact original buffer losslessly
    flip_rgba_vertically(&mut pixels, 2, 3);
    assert_eq!(pixels, original);

    // Edge cases: even height, single row, empty
    let mut even = vec![1, 2, 3, 4, 5, 6, 7, 8];
    flip_rgba_vertically(&mut even, 1, 2);
    assert_eq!(even, vec![5, 6, 7, 8, 1, 2, 3, 4]);

    let mut single = vec![9, 8, 7, 6];
    flip_rgba_vertically(&mut single, 1, 1);
    assert_eq!(single, vec![9, 8, 7, 6]);

    let mut empty: Vec<u8> = Vec::new();
    flip_rgba_vertically(&mut empty, 0, 0);
    assert!(empty.is_empty());
}

#[test]
fn test_sort_instances_back_to_front_and_instance_layout() {
    assert_eq!(size_of::<DrawInstance>(), 84);
    assert_eq!(offset_of!(DrawInstance, model), 0);
    assert_eq!(offset_of!(DrawInstance, color_rgba), 64);
    assert_eq!(offset_of!(DrawInstance, uv_gloss), 80);

    let eye = [0.0, 0.0, 10.0];
    let near = DrawInstance {
        model: Mat4::from_translation([0.0, 0.0, 2.0]),
        color_rgba: [1.0, 0.0, 0.0, 0.2],
        uv_gloss: 1.0,
    };
    let mid = DrawInstance {
        model: Mat4::from_translation([0.0, 0.0, 0.0]),
        color_rgba: [0.0, 1.0, 0.0, 0.2],
        uv_gloss: 1.0,
    };
    let far = DrawInstance {
        model: Mat4::from_translation([0.0, 0.0, -3.0]),
        color_rgba: [0.0, 0.0, 1.0, 0.2],
        uv_gloss: 1.0,
    };

    let mut instances = vec![near, far, mid];
    sort_instances_back_to_front(&mut instances, eye);
    assert_eq!(instances[0].color_rgba[2], 1.0); // far first
    assert_eq!(instances[1].color_rgba[1], 1.0); // mid second
    assert_eq!(instances[2].color_rgba[0], 1.0); // near last
}
