use base64::{engine::general_purpose::STANDARD, Engine as _};
use sumo_core::{
    generate_blank_legend_svg, generate_legend_svg_from_state, generate_legend_svg_with_variant,
    legend_template_hitboxes, localize_builtin_label, render_legend_svg_from_hitboxes,
    sanitize_image_payload, sanitize_svg, t, AppLocale, CubeMode, CubeStageMask, CubeState,
    ImageType, LegendCellShape, LegendTemplateVariant,
};

#[test]
fn test_sanitize_svg_strips_xss_vectors() {
    let malicious_vectors = [
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><script>alert(1)</script><rect x="10" y="10" width="20" height="20" fill="#FACC15"/></svg>"##,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><foreignObject width="100" height="100"><div>xss</div></foreignObject><circle cx="60" cy="60" r="20" fill="#22C55E"/></svg>"##,
        r##"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)" viewBox="0 0 120 120"><rect onclick="evil()" x="0" y="0" width="10" height="10" fill="#3B82F6"/></svg>"##,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><path d="M0 0 L10 10" href="javascript:alert(1)" fill="#EF4444"/></svg>"##,
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 120 120"><polygon points="0,0 10,0 10,10" xlink:href="https://evil.example/a.svg" fill="#F97316"/></svg>"##,
    ];

    for raw in malicious_vectors {
        let cleaned = sanitize_svg(raw).expect("valid root <svg> must sanitize to Some(...)");
        let lower = cleaned.to_ascii_lowercase();
        assert!(!lower.contains("<script"), "script tag leaked: {cleaned}");
        assert!(!lower.contains("alert(1)"), "script body leaked: {cleaned}");
        assert!(
            !lower.contains("foreignobject"),
            "foreignObject leaked: {cleaned}"
        );
        assert!(!lower.contains("onload"), "onload attr leaked: {cleaned}");
        assert!(!lower.contains("onclick"), "onclick attr leaked: {cleaned}");
        assert!(
            !lower.contains("javascript:"),
            "javascript: URI leaked: {cleaned}"
        );
        assert!(
            !lower.contains("https://evil.example"),
            "remote xlink:href leaked: {cleaned}"
        );
        assert!(!lower.contains("href="), "href attribute leaked: {cleaned}");

        let doc = roxmltree::Document::parse(&cleaned).expect("sanitized SVG must be valid XML");
        assert_eq!(doc.root_element().tag_name().name(), "svg");
    }

    // Also strip <style>, dangerous CSS style properties, and url(https://...) attributes,
    // while preserving safe inline presentation styles and <marker>/<linearGradient>/<title>.
    let mixed = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><style>body{background:url(https://evil.example/x)}</style><defs><marker id="arr" markerWidth="6" markerHeight="6" refX="4" refY="3" orient="auto"><path d="M0,0 L5,3 L0,5 Z" fill="#0F172A"/></marker><linearGradient id="g1" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#38BDF8"/></linearGradient></defs><title>Test &lt;Cube&gt;</title><rect x="5" y="5" width="20" height="20" style="display:inline;fill:#888888;background:url(javascript:alert(1))"/><line x1="10" y1="10" x2="50" y2="50" stroke="#0F172A" marker-end="url(#arr)"/><path d="M0 0 L5 5" fill="url(https://evil.example/p)"/></svg>"##;
    let cleaned_mixed = sanitize_svg(mixed).expect("mixed SVG should sanitize cleanly");
    let lower_mixed = cleaned_mixed.to_ascii_lowercase();
    assert!(!lower_mixed.contains("<style"));
    assert!(!lower_mixed.contains("https://evil.example"));
    assert!(!lower_mixed.contains("javascript:"));
    assert!(cleaned_mixed.contains("<marker"));
    assert!(cleaned_mixed.contains("<linearGradient"));
    assert!(cleaned_mixed.contains("marker-end=\"url(#arr)\""));
    assert!(cleaned_mixed.contains("fill:#888888"));
    assert!(cleaned_mixed.contains("<title>Test &lt;Cube&gt;</title>"));

    // Reject non-SVG, malformed XML, and DTD/XXE declarations.
    assert!(sanitize_svg("").is_none());
    assert!(sanitize_svg("<div>not svg</div>").is_none());
    assert!(sanitize_svg(r#"<!DOCTYPE svg [<!ENTITY x "a">]><svg/>"#).is_none());

    // Entity-encoded / whitespace-obfuscated dangerous URI schemes and unsafe elements must be stripped.
    let obfuscated = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><a href="&#x6a;avascript:alert(1)"><rect x="0" y="0" width="10" height="10" fill="#FACC15"/></a><rect x="2" y="2" width="10" height="10" fill="j&#x09;avascript:alert(1)" stroke="url&#x09;(/remote)" style="fill:#22C55E;behavior:url(x)"/><image href="https://evil.example/img.png"/><use href="#evil"/></svg>"##;
    let cleaned_obf = sanitize_svg(obfuscated).expect("root svg survives stripping bad children");
    let lower_obf = cleaned_obf.to_ascii_lowercase();
    assert!(!lower_obf.contains("javascript:"));
    assert!(!lower_obf.contains("/remote"));
    assert!(!lower_obf.contains("behavior"));
    assert!(!lower_obf.contains("<image"));
    assert!(!lower_obf.contains("<use"));
    assert!(!lower_obf.contains("<a "));
    assert!(cleaned_obf.contains("style=\"fill:#22C55E\""));
}

#[test]
fn test_sanitize_image_payload_decodes_base64_and_rejects_malicious() {
    let malicious_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><script>alert(1)</script><rect x="0" y="0" width="20" height="20" fill="#FACC15"/></svg>"##;
    let encoded_svg = STANDARD.encode(malicious_svg.as_bytes());
    let data_uri = format!("data:image/svg+xml;base64,{encoded_svg}");

    let (cleaned, img_type) = sanitize_image_payload(&data_uri, "svg");
    assert_eq!(img_type, ImageType::Svg);
    assert!(cleaned.starts_with("<svg"));
    assert!(!cleaned.to_ascii_lowercase().contains("<script"));
    assert!(cleaned.contains("#FACC15"));

    // Percent-encoded SVG data URI should also decode and sanitize.
    let pct_uri = "data:image/svg+xml;charset=utf-8,%3Csvg%20onload%3D%22alert(1)%22%3E%3Crect%20fill%3D%22%2322C55E%22%2F%3E%3C%2Fsvg%3E";
    let (cleaned_pct, pct_type) = sanitize_image_payload(pct_uri, "");
    assert_eq!(pct_type, ImageType::Svg);
    assert!(!cleaned_pct.to_ascii_lowercase().contains("onload"));
    assert!(cleaned_pct.contains("#22C55E"));

    // Spoofed HTML payload must be rejected completely.
    let html_b64 = STANDARD.encode(b"<script>alert(1)</script>");
    let fake_uri = format!("data:text/html;base64,{html_b64}");
    assert_eq!(
        sanitize_image_payload(&fake_uri, "svg"),
        (String::new(), ImageType::Empty)
    );
    assert_eq!(
        sanitize_image_payload(&fake_uri, "png"),
        (String::new(), ImageType::Empty)
    );

    // Valid raster base64 data URI should pass through with normalized ImageType.
    let png_uri = format!("data:image/png;base64,{}", STANDARD.encode(b"\x89PNG\r\n"));
    let (out_png, out_type) = sanitize_image_payload(&png_uri, "");
    assert_eq!(out_type, ImageType::Png);
    assert_eq!(out_png, png_uri);

    let jpg_uri = format!("data:image/jpg;base64,{}", STANDARD.encode(b"\xff\xd8\xff"));
    let (out_jpg, jpg_type) = sanitize_image_payload(&jpg_uri, "jpg");
    assert_eq!(jpg_type, ImageType::Jpeg);
    assert_eq!(out_jpg, jpg_uri);

    let webp_uri = format!("data:image/webp;base64,{}", STANDARD.encode(b"RIFFWEBP"));
    let (out_webp, webp_type) = sanitize_image_payload(&webp_uri, "");
    assert_eq!(webp_type, ImageType::Webp);
    assert_eq!(out_webp, webp_uri);

    assert_eq!(
        sanitize_image_payload("data:image/png;base64,!!!not-base64!!!", "png"),
        (String::new(), ImageType::Empty)
    );
}

#[test]
fn test_generate_blank_templates_all_modes_valid_svg() {
    for mode in CubeMode::ALL {
        let n = usize::from(mode.size());
        for variant in [
            LegendTemplateVariant::TopView,
            LegendTemplateVariant::FullNet,
        ] {
            let svg = generate_blank_legend_svg(mode, variant);
            let sanitized = sanitize_svg(&svg).expect("blank template must pass sanitize_svg");
            let doc =
                roxmltree::Document::parse(&sanitized).expect("blank template must parse as XML");
            assert_eq!(doc.root_element().tag_name().name(), "svg");
            assert_eq!(doc.root_element().attribute("viewBox"), Some("0 0 120 120"));

            let hitboxes = legend_template_hitboxes(mode, variant);
            let expected_count = match variant {
                LegendTemplateVariant::TopView => n * n + 4 * n,
                LegendTemplateVariant::FullNet => 3 * n * n,
            };
            assert_eq!(hitboxes.len(), expected_count);

            // Verify every hitbox contains its own geometric center.
            for hb in &hitboxes {
                let (cx, cy) = match &hb.shape {
                    LegendCellShape::Rect {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => (x + width * 0.5, y + height * 0.5),
                    LegendCellShape::Polygon { points } => {
                        let sx: f64 = points.iter().map(|p| p.0).sum();
                        let sy: f64 = points.iter().map(|p| p.1).sum();
                        (sx * 0.25, sy * 0.25)
                    }
                };
                assert!(
                    hb.contains_point(cx, cy),
                    "hitbox {} must contain its center ({cx}, {cy})",
                    hb.cell_id
                );
                let (bx, by, bw, bh) = hb.bounds();
                assert!(bw > 0.0 && bh > 0.0);
                assert!(bx >= 0.0 && by >= 0.0 && bx + bw <= 120.0 && by + bh <= 120.0);
            }
        }
    }
}

#[test]
fn test_generate_legend_svg_from_state_and_stage_masks() {
    let solved3 = CubeState::solved(CubeMode::Cube3x3);
    let full_svg = generate_legend_svg_from_state(&solved3, CubeMode::Cube3x3, CubeStageMask::Full);
    assert!(sanitize_svg(&full_svg).is_some());
    assert!(full_svg.contains("#FACC15"));
    assert!(full_svg.contains("#22C55E"));
    assert!(full_svg.contains("#F97316"));
    assert!(!full_svg.contains("#525E70"));

    // F2L mask should gray out non-center top-layer stickers (#525E70) while keeping F2L & U center colored.
    let f2l_svg = generate_legend_svg_from_state(&solved3, CubeMode::Cube3x3, CubeStageMask::F2l);
    assert!(sanitize_svg(&f2l_svg).is_some());
    assert!(f2l_svg.contains("#525E70"));
    assert!(f2l_svg.contains(r#"data-cell="U4""#));

    // CrossTop uses upside-down canonical palette (White on U).
    let cross_svg =
        generate_legend_svg_from_state(&solved3, CubeMode::Cube3x3, CubeStageMask::CrossTop);
    assert!(sanitize_svg(&cross_svg).is_some());
    assert!(cross_svg.contains("#F8FAFC"));

    // 2x2 and 4x4 state SVGs also generate cleanly.
    for mode in [CubeMode::Cube2x2, CubeMode::Cube4x4] {
        let state = CubeState::from_algorithm_case("R U R' U'", mode, false).unwrap();
        let svg = generate_legend_svg_from_state(&state, mode, CubeStageMask::Full);
        let clean = sanitize_svg(&svg).expect("NxN state SVG must sanitize");
        assert!(roxmltree::Document::parse(&clean).is_ok());

        let top_svg = generate_legend_svg_with_variant(
            &state,
            mode,
            CubeStageMask::Full,
            LegendTemplateVariant::TopView,
        );
        let clean_top = sanitize_svg(&top_svg).expect("NxN top-view state SVG must sanitize");
        assert!(roxmltree::Document::parse(&clean_top).is_ok());
    }
}

#[test]
fn test_sanitize_svg_preserves_all_bundled_presets_and_move_assets() {
    let presets = [
        include_str!("../../../assets/presets/2x2.json"),
        include_str!("../../../assets/presets/3x3.json"),
        include_str!("../../../assets/presets/4x4.json"),
    ];

    let mut total_checked = 0usize;
    for raw_json in presets {
        let pack: sumo_core::PresetPackDefinition = serde_json::from_str(raw_json).unwrap();
        for module in &pack.modules {
            let clean_icon =
                sanitize_svg(&module.icon_svg).expect("module icon_svg must survive sanitize_svg");
            assert!(roxmltree::Document::parse(&clean_icon).is_ok());
            total_checked += 1;

            for st in &module.states {
                let clean_state = sanitize_svg(&st.image_svg)
                    .expect("preset state image_svg must survive sanitize_svg");
                assert!(roxmltree::Document::parse(&clean_state).is_ok());
                if st.image_svg.contains("<marker") {
                    assert!(
                        clean_state.contains("<marker"),
                        "marker must be preserved for {}",
                        st.preset_key
                    );
                }
                total_checked += 1;
            }
        }
    }
    assert!(total_checked > 350);

    let app_icon =
        include_str!("../../../assets/icons/hicolor/scalable/apps/io.github.rovrry.sumo-cube.svg");
    let clean_app_icon = sanitize_svg(app_icon).expect("app icon must sanitize");
    assert!(clean_app_icon.contains("<linearGradient"));
    assert!(clean_app_icon.contains("fill=\"url(#bg)\""));

    let move_r = include_str!("../../../assets/cube-moves/3x3/R.svg");
    let clean_move_r = sanitize_svg(move_r).expect("move icon R.svg must sanitize");
    assert!(!clean_move_r.contains("namedview"));
    assert!(!clean_move_r.contains("sodipodi"));
    assert!(clean_move_r.contains("style=\"display:inline;fill:#ffff00\""));
}

#[test]
fn test_i18n_dictionary_and_builtin_entity_labels() {
    assert_eq!(t("nav.library", AppLocale::ZhCn), "公式库");
    assert_eq!(t("nav.library", AppLocale::EnUs), "Library");
    assert_eq!(t("timer.ao5", AppLocale::EnUs), "Ao5 · Best");
    assert_eq!(t("common.save", AppLocale::ZhCn), "保存");
    assert_eq!(t("common.save", AppLocale::EnUs), "Save");
    assert_eq!(t("nonexistent.key", AppLocale::EnUs), "");

    assert_eq!(
        localize_builtin_label("层先法", AppLocale::EnUs),
        "Beginner LBL"
    );
    assert_eq!(localize_builtin_label("层先法", AppLocale::ZhCn), "层先法");
    assert_eq!(
        localize_builtin_label("全部状态", AppLocale::EnUs),
        "All Cases"
    );
    assert_eq!(
        localize_builtin_label("Custom User Set", AppLocale::EnUs),
        "Custom User Set"
    );
}

#[test]
fn test_sanitize_svg_deduplicates_case_variant_attributes_and_generator_escapes_fill() {
    let dup_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><rect fill="#000" FILL="#fff" width="10" WIDTH="20" style="fill:#111" STYLE="fill:#222"/><rect fill="#123456" FILL="javascript:alert(1)"/></svg>"##;
    let cleaned = sanitize_svg(dup_svg).expect("duplicate-attr SVG must sanitize");
    let doc = roxmltree::Document::parse(&cleaned).expect("deduplicated SVG must be valid XML");
    let rects: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("rect"))
        .collect();
    assert_eq!(rects.len(), 2);
    assert_eq!(rects[0].attribute("fill"), Some("#fff"));
    assert_eq!(rects[0].attribute("width"), Some("20"));
    assert_eq!(rects[0].attribute("style"), Some("fill:#222"));
    assert_eq!(rects[1].attribute("fill"), Some("#123456"));
    assert_eq!(cleaned.matches("fill=\"").count(), 2);

    // render_legend_svg_from_hitboxes must XML-escape hostile fill strings in both Rect and Polygon modes.
    let hostile_fill = r##"#FACC15" onclick="alert(1)<>&'"##;
    for variant in [
        LegendTemplateVariant::TopView,
        LegendTemplateVariant::FullNet,
    ] {
        let rendered =
            render_legend_svg_from_hitboxes(CubeMode::Cube2x2, variant, |_| hostile_fill);
        let parsed = roxmltree::Document::parse(&rendered)
            .expect("rendered legend SVG with escaped fill must remain valid XML");
        assert!(
            parsed
                .descendants()
                .filter(|n| n.has_tag_name("rect") || n.has_tag_name("polygon"))
                .all(|n| n.attribute("fill") == Some(hostile_fill)
                    && n.attribute("onclick").is_none())
        );
    }
}
