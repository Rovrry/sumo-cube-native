//! Strict DOM-whitelist SVG sanitizer and image data-URI payload normalizer.
//!
//! Uses `roxmltree` for read-only XML parsing (with DTD disabled) and reconstructs
//! clean SVG markup containing only whitelisted graphic elements, safe attributes,
//! and strictly escaped text/attribute values.

use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine as _,
};
use roxmltree::{Document, Node, NodeType, ParsingOptions};

use crate::domain::ImageType;

const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// Strictly sanitizes a raw SVG string using a read-only XML parser and element/attribute whitelist.
///
/// Returns `None` if the input is empty, malformed XML, contains DTD/entity declarations,
/// or does not have `<svg>` as its root element.
pub fn sanitize_svg(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let opts = ParsingOptions {
        allow_dtd: false,
        ..Default::default()
    };
    let doc = Document::parse_with_options(trimmed, opts).ok()?;
    let root = doc.root_element();
    if !is_svg_namespace(root) || !root.tag_name().name().eq_ignore_ascii_case("svg") {
        return None;
    }

    let mut out = String::with_capacity(trimmed.len());
    serialize_sanitized_node(root, true, &mut out);
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Sanitizes an imported/stored image string and resolves its canonical [`ImageType`].
///
/// Supports:
/// - Raw `<svg ...>` or `<?xml ...><svg ...>` markup
/// - `data:image/svg+xml;base64,...` and percent-encoded `data:image/svg+xml,...` / `;charset=utf-8,...`
/// - Valid base64 raster data URIs (`png`, `jpeg`, `jpg`, `webp`)
///
/// Any malicious, malformed, or unsupported payload (such as `data:text/html;base64,...`)
/// returns `(String::new(), ImageType::Empty)`.
pub fn sanitize_image_payload(image: &str, image_type: &str) -> (String, ImageType) {
    let trimmed = image.trim();
    if trimmed.is_empty() {
        return (String::new(), ImageType::Empty);
    }

    if has_ascii_prefix_ignore_case(trimmed, "data:") {
        return sanitize_data_uri(trimmed);
    }

    let is_svg_hint = image_type.trim().eq_ignore_ascii_case("svg");
    let looks_like_svg_xml = has_ascii_prefix_ignore_case(trimmed, "<svg")
        || has_ascii_prefix_ignore_case(trimmed, "<?xml");

    if is_svg_hint || looks_like_svg_xml {
        if let Some(clean) = sanitize_svg(trimmed) {
            return (clean, ImageType::Svg);
        }
    }

    (String::new(), ImageType::Empty)
}

fn sanitize_data_uri(uri: &str) -> (String, ImageType) {
    let Some((header, payload)) = uri.split_once(',') else {
        return (String::new(), ImageType::Empty);
    };
    let header_lower = header.to_ascii_lowercase();

    if header_lower == "data:image/svg+xml" || header_lower.starts_with("data:image/svg+xml;") {
        let params: Vec<&str> = header_lower.split(';').skip(1).map(str::trim).collect();
        let is_base64 = params.contains(&"base64");

        let decoded_opt = if is_base64 {
            let valid_params = params
                .iter()
                .all(|p| *p == "base64" || *p == "charset=utf-8" || *p == "utf8");
            if !valid_params {
                return (String::new(), ImageType::Empty);
            }
            decode_base64_utf8(payload)
        } else {
            let valid_params = params
                .iter()
                .all(|p| p.is_empty() || *p == "charset=utf-8" || *p == "utf8");
            if !valid_params {
                return (String::new(), ImageType::Empty);
            }
            percent_decode_utf8(payload)
        };

        if let Some(raw_svg) = decoded_opt {
            if let Some(clean) = sanitize_svg(&raw_svg) {
                return (clean, ImageType::Svg);
            }
        }
        return (String::new(), ImageType::Empty);
    }

    let detected_type = match header_lower.as_str() {
        "data:image/png;base64" => Some(ImageType::Png),
        "data:image/jpeg;base64" | "data:image/jpg;base64" => Some(ImageType::Jpeg),
        "data:image/webp;base64" => Some(ImageType::Webp),
        _ => None,
    };

    if let Some(img_type) = detected_type {
        if !payload.is_empty()
            && payload
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
            && STANDARD.decode(payload).is_ok()
        {
            return (uri.to_string(), img_type);
        }
    }

    (String::new(), ImageType::Empty)
}

fn has_ascii_prefix_ignore_case(haystack: &str, prefix: &str) -> bool {
    let hb = haystack.as_bytes();
    let pb = prefix.as_bytes();
    hb.len() >= pb.len() && hb[..pb.len()].eq_ignore_ascii_case(pb)
}

fn decode_base64_utf8(payload: &str) -> Option<String> {
    let compact: String = payload
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if compact.is_empty() {
        return None;
    }
    let bytes = STANDARD
        .decode(&compact)
        .or_else(|_| STANDARD_NO_PAD.decode(&compact))
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn is_svg_namespace(node: Node<'_, '_>) -> bool {
    matches!(node.tag_name().namespace(), None | Some(SVG_NS))
}

fn canonical_allowed_tag(raw_name: &str) -> Option<&'static str> {
    match raw_name.to_ascii_lowercase().as_str() {
        "svg" => Some("svg"),
        "g" => Some("g"),
        "rect" => Some("rect"),
        "path" => Some("path"),
        "polygon" => Some("polygon"),
        "polyline" => Some("polyline"),
        "circle" => Some("circle"),
        "ellipse" => Some("ellipse"),
        "line" => Some("line"),
        "defs" => Some("defs"),
        "marker" => Some("marker"),
        "lineargradient" => Some("linearGradient"),
        "stop" => Some("stop"),
        "clippath" => Some("clipPath"),
        "title" => Some("title"),
        _ => None,
    }
}

fn canonical_allowed_attr(raw_name: &str) -> Option<&'static str> {
    let lower = raw_name.to_ascii_lowercase();
    if lower.starts_with("on") || lower == "href" {
        return None;
    }
    match lower.as_str() {
        "version" => Some("version"),
        "viewbox" => Some("viewBox"),
        "width" => Some("width"),
        "height" => Some("height"),
        "preserveaspectratio" => Some("preserveAspectRatio"),
        "id" => Some("id"),
        "class" => Some("class"),
        "d" => Some("d"),
        "points" => Some("points"),
        "x" => Some("x"),
        "y" => Some("y"),
        "x1" => Some("x1"),
        "y1" => Some("y1"),
        "x2" => Some("x2"),
        "y2" => Some("y2"),
        "rx" => Some("rx"),
        "ry" => Some("ry"),
        "cx" => Some("cx"),
        "cy" => Some("cy"),
        "r" => Some("r"),
        "fill" => Some("fill"),
        "fill-opacity" => Some("fill-opacity"),
        "fill-rule" => Some("fill-rule"),
        "stroke" => Some("stroke"),
        "stroke-width" => Some("stroke-width"),
        "stroke-linecap" => Some("stroke-linecap"),
        "stroke-linejoin" => Some("stroke-linejoin"),
        "stroke-dasharray" => Some("stroke-dasharray"),
        "stroke-dashoffset" => Some("stroke-dashoffset"),
        "stroke-opacity" => Some("stroke-opacity"),
        "stroke-miterlimit" => Some("stroke-miterlimit"),
        "opacity" => Some("opacity"),
        "transform" => Some("transform"),
        "display" => Some("display"),
        "visibility" => Some("visibility"),
        "clip-path" => Some("clip-path"),
        "clip-rule" => Some("clip-rule"),
        "clippathunits" => Some("clipPathUnits"),
        "marker-end" => Some("marker-end"),
        "marker-start" => Some("marker-start"),
        "marker-mid" => Some("marker-mid"),
        "markerwidth" => Some("markerWidth"),
        "markerheight" => Some("markerHeight"),
        "refx" => Some("refX"),
        "refy" => Some("refY"),
        "orient" => Some("orient"),
        "markerunits" => Some("markerUnits"),
        "gradientunits" => Some("gradientUnits"),
        "gradienttransform" => Some("gradientTransform"),
        "spreadmethod" => Some("spreadMethod"),
        "offset" => Some("offset"),
        "stop-color" => Some("stop-color"),
        "stop-opacity" => Some("stop-opacity"),
        "data-cell" => Some("data-cell"),
        "data-face" => Some("data-face"),
        "data-role" => Some("data-role"),
        "data-id" => Some("data-id"),
        "style" => Some("style"),
        _ => None,
    }
}

fn is_safe_local_url_ref(trimmed: &str) -> bool {
    let Some(inner) = trimmed
        .strip_prefix("url(#")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    !inner.is_empty()
        && inner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn compact_ascii_lower(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn contains_dangerous_scheme_or_uri(compact_lower: &str) -> bool {
    compact_lower.contains("javascript:")
        || compact_lower.contains("vbscript:")
        || compact_lower.contains("data:")
        || compact_lower.contains("http:")
        || compact_lower.contains("https:")
        || compact_lower.contains("//")
        || compact_lower.contains("expression(")
}

fn is_safe_attr_value(canonical_attr: &str, value: &str) -> bool {
    let trimmed = value.trim();
    let compact = compact_ascii_lower(trimmed);
    if contains_dangerous_scheme_or_uri(&compact) {
        return false;
    }

    let trimmed_lower = trimmed.to_ascii_lowercase();
    if matches!(
        canonical_attr,
        "marker-end" | "marker-start" | "marker-mid" | "clip-path"
    ) {
        return trimmed_lower == "none" || is_safe_local_url_ref(trimmed);
    }

    if compact.contains("url(") {
        if matches!(canonical_attr, "fill" | "stroke") {
            return is_safe_local_url_ref(trimmed);
        }
        return false;
    }

    true
}

fn sanitize_inline_style(raw_style: &str) -> Option<String> {
    let mut kept = Vec::new();
    for decl in raw_style.split(';') {
        let decl_trimmed = decl.trim();
        if decl_trimmed.is_empty() {
            continue;
        }
        let Some((prop_raw, val_raw)) = decl_trimmed.split_once(':') else {
            continue;
        };
        let prop = prop_raw.trim().to_ascii_lowercase();
        let val = val_raw.trim();

        let allowed_prop = matches!(
            prop.as_str(),
            "fill"
                | "fill-opacity"
                | "fill-rule"
                | "stroke"
                | "stroke-width"
                | "stroke-linecap"
                | "stroke-linejoin"
                | "stroke-dasharray"
                | "stroke-dashoffset"
                | "stroke-opacity"
                | "stroke-miterlimit"
                | "opacity"
                | "display"
                | "visibility"
                | "stop-color"
                | "stop-opacity"
        );
        let compact_val = compact_ascii_lower(val);
        if !allowed_prop || val.is_empty() || contains_dangerous_scheme_or_uri(&compact_val) {
            continue;
        }

        let val_lower = val.to_ascii_lowercase();
        if val_lower.contains("url(")
            || val_lower.contains("expression")
            || val_lower.contains("behavior")
            || val_lower.contains("-moz-binding")
            || val_lower.contains("@import")
            || val_lower.contains("/*")
        {
            continue;
        }

        let safe_chars = val.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'#' | b'.' | b',' | b'%' | b' ' | b'\t' | b'+' | b'-')
        });
        if safe_chars {
            kept.push(format!("{prop}:{val}"));
        }
    }

    if kept.is_empty() {
        None
    } else {
        Some(kept.join(";"))
    }
}

pub(crate) fn push_escaped_xml_attr(value: &str, out: &mut String) {
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
}

fn push_escaped_xml_text(value: &str, out: &mut String) {
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
}

fn serialize_sanitized_node(node: Node<'_, '_>, is_root: bool, out: &mut String) {
    if node.node_type() != NodeType::Element || !is_svg_namespace(node) {
        return;
    }

    let Some(tag) = canonical_allowed_tag(node.tag_name().name()) else {
        return;
    };

    out.push('<');
    out.push_str(tag);

    if is_root {
        out.push_str(" xmlns=\"");
        out.push_str(SVG_NS);
        out.push('"');
    }

    let mut attrs: Vec<(&'static str, String)> = Vec::new();
    for attr in node.attributes() {
        // Strip all namespace-prefixed attributes (e.g. xlink:href, sodipodi:*, inkscape:*).
        if attr.namespace().is_some() {
            continue;
        }
        let Some(canonical_attr) = canonical_allowed_attr(attr.name()) else {
            continue;
        };

        let sanitized_val = if canonical_attr == "style" {
            let Some(clean_style) = sanitize_inline_style(attr.value()) else {
                continue;
            };
            clean_style
        } else {
            if !is_safe_attr_value(canonical_attr, attr.value()) {
                continue;
            }
            attr.value().to_string()
        };

        if let Some((_, existing_val)) = attrs.iter_mut().find(|(k, _)| *k == canonical_attr) {
            *existing_val = sanitized_val;
        } else {
            attrs.push((canonical_attr, sanitized_val));
        }
    }

    for (canonical_attr, attr_val) in attrs {
        out.push(' ');
        out.push_str(canonical_attr);
        out.push_str("=\"");
        push_escaped_xml_attr(&attr_val, out);
        out.push('"');
    }

    let mut inner = String::new();
    if tag == "title" {
        for child in node.children() {
            if child.node_type() == NodeType::Text {
                if let Some(text) = child.text() {
                    push_escaped_xml_text(text, &mut inner);
                }
            }
        }
    } else {
        for child in node.children() {
            if child.node_type() == NodeType::Element {
                serialize_sanitized_node(child, false, &mut inner);
            }
        }
    }

    if inner.is_empty() {
        out.push_str("/>");
    } else {
        out.push('>');
        out.push_str(&inner);
        out.push_str("</");
        out.push_str(tag);
        out.push('>');
    }
}
