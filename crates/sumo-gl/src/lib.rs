//! Hardware-accelerated OpenGL / GLES 3.0 MagLev 3D cube geometry, math, and scene engine.

pub mod math;
pub mod mesh;
pub mod offscreen;
pub mod renderer;
pub mod scene;

pub use glow;
pub use math::Mat4;
pub use mesh::{
    build_arrow_mesh, build_florian_cubie_mesh, build_ring_mesh, build_sphere_mesh,
    build_sticker_mesh, build_strut_mesh, MeshData, Vertex,
};
pub use offscreen::{flip_rgba_vertically, OffscreenTarget};
pub use renderer::{
    build_shader_source, detect_shader_profile, sort_instances_back_to_front, GlError,
    GlShaderProfile, MaglevRenderer, CUBIE_FRAG_BODY, CUBIE_VERT_BODY,
};
pub use scene::{
    ease_maglev_snap, DrawInstance, MaglevSceneState, MaglevViewMode, SceneDrawBatches,
};

/// Workspace package version identifier.
pub fn gl_version() -> &'static str {
    sumo_core::core_version()
}
