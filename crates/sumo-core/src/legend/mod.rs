//! SVG whitelist sanitization and 2D cube legend template/state SVG generation.

pub mod svg_generator;
pub mod svg_sanitizer;

pub use svg_generator::{
    generate_blank_legend_svg, generate_legend_svg_from_state, generate_legend_svg_with_variant,
    legend_template_hitboxes, render_legend_svg_from_hitboxes, LegendCellHitbox, LegendCellShape,
    LegendTemplateVariant,
};
pub use svg_sanitizer::{sanitize_image_payload, sanitize_svg};
