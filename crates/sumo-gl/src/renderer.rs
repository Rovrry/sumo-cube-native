//! Hardware-accelerated OpenGL 3.3 Core / GLES 3.0 instanced renderer for MagLev 3D scenes.

use std::mem::size_of;

use glow::HasContext;
use thiserror::Error;

use crate::mesh::{
    build_arrow_mesh, build_florian_cubie_mesh, build_ring_mesh, build_sphere_mesh,
    build_sticker_mesh, build_strut_mesh, MeshData, Vertex,
};
use crate::scene::{DrawInstance, MaglevSceneState};

/// Embedded vertex shader body without `#version` directive.
pub const CUBIE_VERT_BODY: &str = include_str!("shaders/cubie.vert.glsl");
/// Embedded fragment shader body without `#version` directive.
pub const CUBIE_FRAG_BODY: &str = include_str!("shaders/cubie.frag.glsl");

/// Target GLSL profile dynamically chosen from the active OpenGL / GLES context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlShaderProfile {
    Desktop330,
    Es300,
}

/// Errors produced during OpenGL / GLES resource setup or offscreen FBO rendering.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GlError {
    #[error("failed to create OpenGL {kind} object: {message}")]
    ObjectCreation { kind: &'static str, message: String },
    #[error("failed to compile {stage} shader: {log}")]
    ShaderCompile { stage: &'static str, log: String },
    #[error("failed to link shader program: {log}")]
    ProgramLink { log: String },
    #[error("invalid offscreen render dimensions: {width}x{height}")]
    InvalidDimensions { width: i32, height: i32 },
    #[error("offscreen framebuffer incomplete (status 0x{status:04x})")]
    IncompleteFramebuffer { status: u32 },
    #[error("pixel buffer size overflow for {width}x{height}")]
    BufferOverflow { width: i32, height: i32 },
}

/// Detects whether a GL context requires `#version 300 es` (`Es300`) or `#version 330 core` (`Desktop330`).
pub fn detect_shader_profile(version_string: &str, is_embedded: bool) -> GlShaderProfile {
    if is_embedded {
        return GlShaderProfile::Es300;
    }
    let lower = version_string.to_ascii_lowercase();
    if lower.contains("opengl es")
        || lower.contains("glsl es")
        || lower.contains("webgl")
        || lower.starts_with("es ")
        || lower.contains(" es ")
    {
        GlShaderProfile::Es300
    } else {
        GlShaderProfile::Desktop330
    }
}

/// Prepends the appropriate GLSL version header (and ES precision qualifier) onto a shader body.
pub fn build_shader_source(profile: GlShaderProfile, body: &str, is_fragment: bool) -> String {
    let stripped = body
        .lines()
        .filter(|line| !line.trim_start().starts_with("#version"))
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed_body = stripped.trim_start_matches(['\r', '\n']);

    let header = match (profile, is_fragment) {
        (GlShaderProfile::Desktop330, _) => "#version 330 core\n",
        (GlShaderProfile::Es300, true) => "#version 300 es\nprecision highp float;\n",
        (GlShaderProfile::Es300, false) => "#version 300 es\nprecision highp float;\n",
    };

    let mut out = String::with_capacity(header.len() + trimmed_body.len() + 1);
    out.push_str(header);
    out.push_str(trimmed_body);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Sorts translucent draw instances strictly back-to-front relative to `camera_eye`.
pub fn sort_instances_back_to_front(instances: &mut [DrawInstance], camera_eye: [f32; 3]) {
    instances.sort_by(|a, b| {
        let da = dist_sq_from_eye(a, camera_eye);
        let db = dist_sq_from_eye(b, camera_eye);
        db.total_cmp(&da)
    });
}

fn dist_sq_from_eye(inst: &DrawInstance, eye: [f32; 3]) -> f32 {
    let dx = inst.model.0[12] - eye[0];
    let dy = inst.model.0[13] - eye[1];
    let dz = inst.model.0[14] - eye[2];
    dx * dx + dy * dy + dz * dz
}

struct MeshGpu {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: glow::Buffer,
    instance_vbo: glow::Buffer,
    index_count: i32,
}

impl MeshGpu {
    unsafe fn upload(gl: &glow::Context, mesh: &MeshData) -> Result<Self, GlError> {
        let index_count =
            i32::try_from(mesh.indices.len()).map_err(|_| GlError::ObjectCreation {
                kind: "index buffer",
                message: "mesh index count exceeds i32::MAX".to_string(),
            })?;

        let vao = gl
            .create_vertex_array()
            .map_err(|message| GlError::ObjectCreation {
                kind: "vertex array",
                message,
            })?;

        let vbo = match gl.create_buffer() {
            Ok(buf) => buf,
            Err(message) => {
                gl.delete_vertex_array(vao);
                return Err(GlError::ObjectCreation {
                    kind: "vertex buffer",
                    message,
                });
            }
        };

        let ebo = match gl.create_buffer() {
            Ok(buf) => buf,
            Err(message) => {
                gl.delete_buffer(vbo);
                gl.delete_vertex_array(vao);
                return Err(GlError::ObjectCreation {
                    kind: "element buffer",
                    message,
                });
            }
        };

        let instance_vbo = match gl.create_buffer() {
            Ok(buf) => buf,
            Err(message) => {
                gl.delete_buffer(ebo);
                gl.delete_buffer(vbo);
                gl.delete_vertex_array(vao);
                return Err(GlError::ObjectCreation {
                    kind: "instance buffer",
                    message,
                });
            }
        };

        let vertex_stride = size_of::<Vertex>() as i32;
        let instance_stride = size_of::<DrawInstance>() as i32;

        gl.bind_vertex_array(Some(vao));

        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        gl.buffer_data_u8_slice(
            glow::ARRAY_BUFFER,
            bytemuck::cast_slice(&mesh.vertices),
            glow::STATIC_DRAW,
        );
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, vertex_stride, 0);
        gl.enable_vertex_attrib_array(1);
        gl.vertex_attrib_pointer_f32(1, 3, glow::FLOAT, false, vertex_stride, 12);

        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
        gl.buffer_data_u8_slice(
            glow::ELEMENT_ARRAY_BUFFER,
            bytemuck::cast_slice(&mesh.indices),
            glow::STATIC_DRAW,
        );

        gl.bind_buffer(glow::ARRAY_BUFFER, Some(instance_vbo));
        gl.buffer_data_size(glow::ARRAY_BUFFER, instance_stride, glow::STREAM_DRAW);
        for col in 0_u32..4 {
            let loc = 2 + col;
            gl.enable_vertex_attrib_array(loc);
            gl.vertex_attrib_pointer_f32(
                loc,
                4,
                glow::FLOAT,
                false,
                instance_stride,
                (col * 16) as i32,
            );
            gl.vertex_attrib_divisor(loc, 1);
        }
        gl.enable_vertex_attrib_array(6);
        gl.vertex_attrib_pointer_f32(6, 4, glow::FLOAT, false, instance_stride, 64);
        gl.vertex_attrib_divisor(6, 1);
        gl.enable_vertex_attrib_array(7);
        gl.vertex_attrib_pointer_f32(7, 1, glow::FLOAT, false, instance_stride, 80);
        gl.vertex_attrib_divisor(7, 1);

        // Unbind VAO before unbinding ARRAY_BUFFER so the EBO remains attached to the VAO.
        gl.bind_vertex_array(None);
        gl.bind_buffer(glow::ARRAY_BUFFER, None);

        Ok(Self {
            vao,
            vbo,
            ebo,
            instance_vbo,
            index_count,
        })
    }

    unsafe fn draw_instanced(&self, gl: &glow::Context, instances: &[DrawInstance]) {
        if instances.is_empty() {
            return;
        }
        let Ok(instance_count) = i32::try_from(instances.len()) else {
            return;
        };

        gl.bind_vertex_array(Some(self.vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.instance_vbo));
        gl.buffer_data_u8_slice(
            glow::ARRAY_BUFFER,
            bytemuck::cast_slice(instances),
            glow::STREAM_DRAW,
        );
        gl.draw_elements_instanced(
            glow::TRIANGLES,
            self.index_count,
            glow::UNSIGNED_INT,
            0,
            instance_count,
        );
    }

    unsafe fn destroy(&self, gl: &glow::Context) {
        gl.delete_buffer(self.instance_vbo);
        gl.delete_buffer(self.ebo);
        gl.delete_buffer(self.vbo);
        gl.delete_vertex_array(self.vao);
    }
}

/// Instanced OpenGL 3.3 / GLES 3.0 hardware renderer for the MagLev 3D speedcube.
pub struct MaglevRenderer {
    program: glow::Program,
    u_view_proj: Option<glow::UniformLocation>,
    u_camera_eye: Option<glow::UniformLocation>,
    cubie: MeshGpu,
    sticker: MeshGpu,
    sphere: MeshGpu,
    ring: MeshGpu,
    strut: MeshGpu,
    arrow: MeshGpu,
}

impl MaglevRenderer {
    /// Compiles shaders for the active GL/GLES profile and uploads static cube & core meshes.
    ///
    /// # Safety
    ///
    /// `gl` must refer to a valid, current OpenGL 3.3 Core or OpenGL ES 3.0 context.
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, GlError> {
        let ver = gl.version();
        let profile = detect_shader_profile(&ver.vendor_info, ver.is_embedded);
        let vert_src = build_shader_source(profile, CUBIE_VERT_BODY, false);
        let frag_src = build_shader_source(profile, CUBIE_FRAG_BODY, true);

        let program = compile_and_link_program(gl, &vert_src, &frag_src)?;
        let u_view_proj = gl.get_uniform_location(program, "u_view_proj");
        let u_camera_eye = gl.get_uniform_location(program, "u_camera_eye");

        let mut uploaded: Vec<MeshGpu> = Vec::with_capacity(6);
        let meshes = [
            build_florian_cubie_mesh(),
            build_sticker_mesh(),
            build_sphere_mesh(16, 24),
            build_ring_mesh(0.25, 0.035, 24),
            build_strut_mesh(),
            build_arrow_mesh(),
        ];

        for mesh in &meshes {
            match MeshGpu::upload(gl, mesh) {
                Ok(gpu) => uploaded.push(gpu),
                Err(err) => {
                    for item in &uploaded {
                        item.destroy(gl);
                    }
                    gl.delete_program(program);
                    return Err(err);
                }
            }
        }

        let mut iter = uploaded.into_iter();
        let (Some(cubie), Some(sticker), Some(sphere), Some(ring), Some(strut), Some(arrow)) = (
            iter.next(),
            iter.next(),
            iter.next(),
            iter.next(),
            iter.next(),
            iter.next(),
        ) else {
            gl.delete_program(program);
            return Err(GlError::ObjectCreation {
                kind: "mesh batch",
                message: "incomplete GPU mesh array".to_string(),
            });
        };

        Ok(Self {
            program,
            u_view_proj,
            u_camera_eye,
            cubie,
            sticker,
            sphere,
            ring,
            strut,
            arrow,
        })
    }

    /// Renders `scene` into the currently bound framebuffer at `width x height` physical pixels.
    ///
    /// # Safety
    ///
    /// `gl` must refer to the same current OpenGL / GLES context used to construct `self`.
    pub unsafe fn render(
        &self,
        gl: &glow::Context,
        scene: &MaglevSceneState,
        width: i32,
        height: i32,
        clear_rgba: [f32; 4],
    ) {
        if width <= 0 || height <= 0 {
            return;
        }

        gl.viewport(0, 0, width, height);
        gl.clear_color(clear_rgba[0], clear_rgba[1], clear_rgba[2], clear_rgba[3]);
        gl.depth_mask(true);
        gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);

        let aspect = width as f32 / height as f32;
        let view_proj = scene.view_proj_matrix(aspect);
        let eye = scene.camera_eye();
        let mut batches = scene.build_draw_batches();

        gl.use_program(Some(self.program));
        gl.uniform_matrix_4_f32_slice(self.u_view_proj.as_ref(), false, view_proj.as_slice());
        gl.uniform_3_f32_slice(self.u_camera_eye.as_ref(), &eye);

        // Pass 1: Opaque internal hardware, solid shells, stickers, and turn arrow
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(true);
        gl.disable(glow::BLEND);
        gl.enable(glow::CULL_FACE);
        gl.cull_face(glow::BACK);
        gl.front_face(glow::CCW);

        self.sphere.draw_instanced(gl, &batches.opaque_spheres);
        self.ring.draw_instanced(gl, &batches.opaque_rings);
        self.strut.draw_instanced(gl, &batches.opaque_struts);
        self.cubie.draw_instanced(gl, &batches.opaque_cubies);
        self.sticker.draw_instanced(gl, &batches.opaque_stickers);
        self.arrow.draw_instanced(gl, &batches.opaque_arrows);

        // Pass 2: X-Ray translucent outer shells and stickers (back-to-front with depth writes off)
        if !batches.translucent_cubies.is_empty() || !batches.translucent_stickers.is_empty() {
            gl.enable(glow::BLEND);
            gl.blend_func_separate(
                glow::SRC_ALPHA,
                glow::ONE_MINUS_SRC_ALPHA,
                glow::ONE,
                glow::ONE_MINUS_SRC_ALPHA,
            );
            gl.depth_mask(false);

            sort_instances_back_to_front(&mut batches.translucent_cubies, eye);
            self.cubie.draw_instanced(gl, &batches.translucent_cubies);

            sort_instances_back_to_front(&mut batches.translucent_stickers, eye);
            self.sticker
                .draw_instanced(gl, &batches.translucent_stickers);

            gl.depth_mask(true);
            gl.disable(glow::BLEND);
        }

        gl.bind_vertex_array(None);
        gl.bind_buffer(glow::ARRAY_BUFFER, None);
        gl.use_program(None);
    }

    /// Releases all GPU buffers, VAOs, and shader programs owned by this renderer.
    ///
    /// # Safety
    ///
    /// `gl` must refer to the current OpenGL / GLES context that owns these resources,
    /// and `self` must not be used for rendering afterwards.
    pub unsafe fn destroy(&self, gl: &glow::Context) {
        self.cubie.destroy(gl);
        self.sticker.destroy(gl);
        self.sphere.destroy(gl);
        self.ring.destroy(gl);
        self.strut.destroy(gl);
        self.arrow.destroy(gl);
        gl.delete_program(self.program);
    }
}

unsafe fn compile_shader(
    gl: &glow::Context,
    shader_type: u32,
    stage: &'static str,
    source: &str,
) -> Result<glow::Shader, GlError> {
    let shader = gl
        .create_shader(shader_type)
        .map_err(|message| GlError::ObjectCreation {
            kind: stage,
            message,
        })?;
    gl.shader_source(shader, source);
    gl.compile_shader(shader);
    if gl.get_shader_compile_status(shader) {
        Ok(shader)
    } else {
        let log = gl.get_shader_info_log(shader);
        gl.delete_shader(shader);
        Err(GlError::ShaderCompile { stage, log })
    }
}

unsafe fn compile_and_link_program(
    gl: &glow::Context,
    vert_src: &str,
    frag_src: &str,
) -> Result<glow::Program, GlError> {
    let vert = compile_shader(gl, glow::VERTEX_SHADER, "vertex", vert_src)?;
    let frag = match compile_shader(gl, glow::FRAGMENT_SHADER, "fragment", frag_src) {
        Ok(s) => s,
        Err(err) => {
            gl.delete_shader(vert);
            return Err(err);
        }
    };

    let program = match gl.create_program() {
        Ok(p) => p,
        Err(message) => {
            gl.delete_shader(vert);
            gl.delete_shader(frag);
            return Err(GlError::ObjectCreation {
                kind: "shader program",
                message,
            });
        }
    };

    gl.attach_shader(program, vert);
    gl.attach_shader(program, frag);
    gl.link_program(program);
    gl.detach_shader(program, vert);
    gl.detach_shader(program, frag);
    gl.delete_shader(vert);
    gl.delete_shader(frag);

    if gl.get_program_link_status(program) {
        Ok(program)
    } else {
        let log = gl.get_program_info_log(program);
        gl.delete_program(program);
        Err(GlError::ProgramLink { log })
    }
}
