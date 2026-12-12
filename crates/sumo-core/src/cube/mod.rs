//! Cube notation, formula validation, algebraic transforms, NxN simulation, colors, masks, and quaternions.

pub mod color_scheme;
pub mod moves;
pub mod quaternion;
pub mod simulator;
pub mod stage_mask;
pub mod transforms;

pub use color_scheme::{
    build_color_palette, get_valid_front_colors, is_cross_on_top_case, is_daisy_cross_case,
    remap_color_terms_in_text, remap_svg_to_palette, wca_color_def, CubeColorPalette, WcaColorDef,
};
pub use moves::{
    format_formula, is_valid_move_token, mode_letters, normalize_token, resolve_canonical_move,
    tokenize_formula, validate_formula, FormulaError, ValidatedFormula,
};
pub use quaternion::{EulerYxz, Quat};
pub use simulator::{CubeState, Cubie, FaceColor, FaceDir};
pub use stage_mask::{
    get_stage_goal_meta, is_sticker_visible_in_stage, resolve_stage_mask_for_case, CubeStageMask,
    StageGoalMeta,
};
pub use transforms::{
    expand_moves_for_mode, invert_formula, invert_move_token, mirror_formula_lr,
    mirror_move_token_lr, rotate_formula_y,
};
