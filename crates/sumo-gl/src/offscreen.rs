//! Offscreen OpenGL / GLES 3.0 framebuffer target and lossless vertical pixel flip.

use std::num::NonZeroU32;

use glow::HasContext;

use crate::renderer::{GlError, MaglevRenderer};
use crate::scene::MaglevSceneState;

/// Flips an RGBA8 pixel buffer vertically in-place (`width * height * 4` bytes) with zero heap allocations.
pub fn flip_rgba_vertically(pixels: &mut [u8], width: usize, height: usize) {
    if width == 0 || height <= 1 {
        return;
    }
    let Some(row_bytes) = width.checked_mul(4) else {
        return;
    };
    let Some(expected_len) = row_bytes.checked_mul(height) else {
        return;
    };
    if pixels.len() < expected_len {
        return;
    }

    let frame = &mut pixels[..expected_len];
    for y in 0..(height / 2) {
        let top_start = y * row_bytes;
        let bot_start = (height - 1 - y) * row_bytes;
        let (top_half, bot_half) = frame.split_at_mut(bot_start);
        let top_row = &mut top_half[top_start..top_start + row_bytes];
        let bot_row = &mut bot_half[..row_bytes];
        top_row.swap_with_slice(bot_row);
    }
}

/// Offscreen FBO + RGBA8 color texture + 24-bit depth renderbuffer for pixel readback.
pub struct OffscreenTarget {
    fbo: glow::Framebuffer,
    color_tex: glow::Texture,
    depth_rbo: glow::Renderbuffer,
    width: i32,
    height: i32,
}

impl OffscreenTarget {
    /// Allocates an offscreen RGBA8 + 24-bit depth framebuffer of size `width x height`.
    ///
    /// Preserves any existing framebuffer bindings (important inside GTK4 `GtkGLArea`).
    ///
    /// # Safety
    ///
    /// `gl` must refer to a valid, current OpenGL 3.3 Core or OpenGL ES 3.0 context.
    pub unsafe fn new(gl: &glow::Context, width: i32, height: i32) -> Result<Self, GlError> {
        if width <= 0 || height <= 0 {
            return Err(GlError::InvalidDimensions { width, height });
        }
        let _byte_len = checked_rgba_byte_len(width, height)?;

        let prev_draw_fbo = fbo_from_i32(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING));
        let prev_read_fbo = fbo_from_i32(gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING));

        let fbo = gl
            .create_framebuffer()
            .map_err(|message| GlError::ObjectCreation {
                kind: "framebuffer",
                message,
            })?;

        let color_tex = match gl.create_texture() {
            Ok(tex) => tex,
            Err(message) => {
                gl.delete_framebuffer(fbo);
                return Err(GlError::ObjectCreation {
                    kind: "color texture",
                    message,
                });
            }
        };

        let depth_rbo = match gl.create_renderbuffer() {
            Ok(rbo) => rbo,
            Err(message) => {
                gl.delete_texture(color_tex);
                gl.delete_framebuffer(fbo);
                return Err(GlError::ObjectCreation {
                    kind: "depth renderbuffer",
                    message,
                });
            }
        };

        gl.bind_texture(glow::TEXTURE_2D, Some(color_tex));
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width,
            height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        gl.bind_texture(glow::TEXTURE_2D, None);

        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(depth_rbo));
        gl.renderbuffer_storage(glow::RENDERBUFFER, glow::DEPTH_COMPONENT24, width, height);
        gl.bind_renderbuffer(glow::RENDERBUFFER, None);

        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(color_tex),
            0,
        );
        gl.framebuffer_renderbuffer(
            glow::FRAMEBUFFER,
            glow::DEPTH_ATTACHMENT,
            glow::RENDERBUFFER,
            Some(depth_rbo),
        );

        let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
        restore_framebuffer_bindings(gl, prev_draw_fbo, prev_read_fbo);

        if status != glow::FRAMEBUFFER_COMPLETE {
            gl.delete_renderbuffer(depth_rbo);
            gl.delete_texture(color_tex);
            gl.delete_framebuffer(fbo);
            return Err(GlError::IncompleteFramebuffer { status });
        }

        Ok(Self {
            fbo,
            color_tex,
            depth_rbo,
            width,
            height,
        })
    }

    /// Returns the offscreen target width in pixels.
    pub const fn width(&self) -> i32 {
        self.width
    }

    /// Returns the offscreen target height in pixels.
    pub const fn height(&self) -> i32 {
        self.height
    }

    /// Renders `scene` into this offscreen FBO and returns top-to-bottom RGBA8 pixel bytes.
    ///
    /// Saves and restores the caller's previous `FRAMEBUFFER_BINDING`, `VIEWPORT`, and
    /// `PACK_ALIGNMENT` so this is safe to run inside GTK4's `GtkGLArea` (whose default FBO is non-zero).
    ///
    /// # Safety
    ///
    /// `gl` must refer to the same current OpenGL / GLES context used to construct `self` and `renderer`.
    pub unsafe fn render_to_rgba(
        &mut self,
        gl: &glow::Context,
        renderer: &MaglevRenderer,
        scene: &MaglevSceneState,
        clear_rgba: [f32; 4],
    ) -> Result<Vec<u8>, GlError> {
        let byte_len = checked_rgba_byte_len(self.width, self.height)?;

        let prev_draw_fbo = fbo_from_i32(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING));
        let prev_read_fbo = fbo_from_i32(gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING));
        let mut prev_viewport = [0_i32; 4];
        gl.get_parameter_i32_slice(glow::VIEWPORT, &mut prev_viewport);
        let prev_pack_align = gl.get_parameter_i32(glow::PACK_ALIGNMENT);

        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
        renderer.render(gl, scene, self.width, self.height, clear_rgba);

        gl.read_buffer(glow::COLOR_ATTACHMENT0);
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
        let mut pixels = vec![0_u8; byte_len];
        gl.read_pixels(
            0,
            0,
            self.width,
            self.height,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixels)),
        );

        gl.pixel_store_i32(glow::PACK_ALIGNMENT, prev_pack_align);
        restore_framebuffer_bindings(gl, prev_draw_fbo, prev_read_fbo);
        gl.viewport(
            prev_viewport[0],
            prev_viewport[1],
            prev_viewport[2],
            prev_viewport[3],
        );

        flip_rgba_vertically(&mut pixels, self.width as usize, self.height as usize);
        Ok(pixels)
    }

    /// Destroys the offscreen FBO, color attachment texture, and depth renderbuffer.
    ///
    /// # Safety
    ///
    /// `gl` must refer to the current OpenGL / GLES context that owns this target,
    /// and `self` must not be used afterwards.
    pub unsafe fn destroy(&self, gl: &glow::Context) {
        gl.delete_renderbuffer(self.depth_rbo);
        gl.delete_texture(self.color_tex);
        gl.delete_framebuffer(self.fbo);
    }
}

fn checked_rgba_byte_len(width: i32, height: i32) -> Result<usize, GlError> {
    let w = usize::try_from(width).map_err(|_| GlError::InvalidDimensions { width, height })?;
    let h = usize::try_from(height).map_err(|_| GlError::InvalidDimensions { width, height })?;
    w.checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or(GlError::BufferOverflow { width, height })
}

fn fbo_from_i32(raw_id: i32) -> Option<glow::Framebuffer> {
    u32::try_from(raw_id)
        .ok()
        .and_then(NonZeroU32::new)
        .map(glow::NativeFramebuffer)
}

unsafe fn restore_framebuffer_bindings(
    gl: &glow::Context,
    draw_fbo: Option<glow::Framebuffer>,
    read_fbo: Option<glow::Framebuffer>,
) {
    if draw_fbo == read_fbo {
        gl.bind_framebuffer(glow::FRAMEBUFFER, draw_fbo);
    } else {
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, draw_fbo);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, read_fbo);
    }
}
