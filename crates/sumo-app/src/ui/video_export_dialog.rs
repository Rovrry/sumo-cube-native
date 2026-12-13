//! 16:9 / 9:16 Cairo + Pango HUD offscreen video export dialog (`open_video_export_dialog`)
//! streaming raw RGBA8 frames from `Cube3dWidget` into `FfmpegVideoPipe`.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{cairo, gio, glib, pango};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::cube::transforms::expand_moves_for_mode;
use sumo_core::timer::format_timer_ms;
use sumo_core::{AppLocale, CubeColorPalette, CubeMode, CubeStageMask, CubeState, SolvePenalty};
use sumo_gl::{MaglevSceneState, MaglevViewMode};
use sumo_services::video_exporter::{
    build_solve_timeline, compute_video_canvas_layout, detect_ffmpeg_binary, sample_timeline_frame,
    FfmpegVideoPipe, SolveVideoTimeline, TimelineSample, VideoAspectMode, VideoCanvasLayout,
    VideoExportError, VideoLayoutRect, VideoOutputFormat, VideoThemeMode,
};

use crate::runtime::shared_runtime;
use crate::ui::cube3d_widget::Cube3dWidget;
use crate::ui::dialogs::{attach_dialog_toast_overlay, show_toast, tr};
use crate::ui::smart_cube_view::SmartCubeVideoRequest;

const UI_FONT_FAMILY: &str = "Noto Sans CJK SC, Noto Sans SC, Inter, Sans";
const MONO_FONT_FAMILY: &str = "JetBrains Mono, DejaVu Sans Mono, monospace";
const PIPE_QUEUE_CAPACITY: usize = 4;

/// Metadata and solve sequence payload for rendering and encoding an offline HUD solve video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoExportJob {
    pub title: String,
    pub subtitle: String,
    pub date_label: String,
    pub scramble: String,
    pub inspection: Option<String>,
    pub solution: String,
    pub solve_duration_ms: u64,
    pub palette: CubeColorPalette,
}

impl From<SmartCubeVideoRequest> for VideoExportJob {
    fn from(req: SmartCubeVideoRequest) -> Self {
        Self {
            title: req.title,
            subtitle: req.subtitle,
            date_label: req.date_label,
            scramble: req.scramble,
            inspection: req.inspection,
            solution: req.solution,
            solve_duration_ms: req.solve_duration_ms,
            palette: req.palette,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TextHAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy)]
enum TextVAlign {
    Top,
    Middle,
}

#[derive(Debug, Clone, Copy)]
struct HudColors {
    bg: (f64, f64, f64),
    card_fill: (f64, f64, f64),
    card_border: (f64, f64, f64),
    text_primary: (f64, f64, f64),
    text_muted: (f64, f64, f64),
    accent_blue: (f64, f64, f64),
    scramble_green: (f64, f64, f64),
    done_fill: (f64, f64, f64, f64),
    done_text: (f64, f64, f64),
    pending_text: (f64, f64, f64),
    fallback_panel: (f64, f64, f64),
}

impl HudColors {
    fn for_theme(theme: VideoThemeMode) -> Self {
        match theme {
            VideoThemeMode::Dark => Self {
                bg: rgb_u8(11, 17, 32),               // #0B1120
                card_fill: rgb_u8(19, 28, 49),        // #131C31
                card_border: rgb_u8(36, 50, 74),      // #24324A
                text_primary: rgb_u8(248, 250, 252),  // #F8FAFC
                text_muted: rgb_u8(148, 163, 184),    // #94A3B8
                accent_blue: rgb_u8(37, 99, 235),     // #2563EB
                scramble_green: rgb_u8(16, 185, 129), // #10B981
                done_fill: (56.0 / 255.0, 189.0 / 255.0, 248.0 / 255.0, 0.16),
                done_text: rgb_u8(125, 211, 252),    // #7DD3FC
                pending_text: rgb_u8(203, 213, 225), // #CBD5E1
                fallback_panel: rgb_u8(26, 37, 64),
            },
            VideoThemeMode::Light => Self {
                bg: rgb_u8(244, 246, 249),            // #F4F6F9
                card_fill: rgb_u8(255, 255, 255),     // #FFFFFF
                card_border: rgb_u8(226, 232, 240),   // #E2E8F0
                text_primary: rgb_u8(15, 23, 42),     // #0F172A
                text_muted: rgb_u8(100, 116, 139),    // #64748B
                accent_blue: rgb_u8(37, 99, 235),     // #2563EB
                scramble_green: rgb_u8(16, 185, 129), // #10B981
                done_fill: (37.0 / 255.0, 99.0 / 255.0, 235.0 / 255.0, 0.12),
                done_text: rgb_u8(29, 78, 216),   // #1D4ED8
                pending_text: rgb_u8(51, 65, 85), // #334155
                fallback_panel: rgb_u8(241, 245, 249),
            },
        }
    }

    fn gl_clear_rgba(theme: VideoThemeMode) -> [f32; 4] {
        match theme {
            VideoThemeMode::Dark => [19.0 / 255.0, 28.0 / 255.0, 49.0 / 255.0, 1.0],
            VideoThemeMode::Light => [1.0, 1.0, 1.0, 1.0],
        }
    }
}

const fn rgb_u8(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)
}

#[inline]
fn premultiply_rgba_pixel(px: [u8; 4]) -> [u8; 4] {
    let [r, g, b, a] = px;
    let (pr, pg, pb) = if a == 255 {
        (r, g, b)
    } else if a == 0 {
        (0, 0, 0)
    } else {
        let alpha = u16::from(a);
        (
            ((u16::from(r) * alpha + 127) / 255) as u8,
            ((u16::from(g) * alpha + 127) / 255) as u8,
            ((u16::from(b) * alpha + 127) / 255) as u8,
        )
    };
    let packed =
        (u32::from(a) << 24) | (u32::from(pr) << 16) | (u32::from(pg) << 8) | u32::from(pb);
    packed.to_ne_bytes()
}

#[inline]
fn unpremultiply_argb32_pixel(bytes: [u8; 4]) -> [u8; 4] {
    let packed = u32::from_ne_bytes(bytes);
    let a = ((packed >> 24) & 0xff) as u8;
    let pr = ((packed >> 16) & 0xff) as u8;
    let pg = ((packed >> 8) & 0xff) as u8;
    let pb = (packed & 0xff) as u8;
    if a == 0 {
        [0, 0, 0, 0]
    } else if a == 255 {
        [pr, pg, pb, 255]
    } else {
        let alpha = u16::from(a);
        let half = alpha / 2;
        let r = ((u16::from(pr) * 255 + half) / alpha).min(255) as u8;
        let g = ((u16::from(pg) * 255 + half) / alpha).min(255) as u8;
        let b = ((u16::from(pb) * 255 + half) / alpha).min(255) as u8;
        [r, g, b, a]
    }
}

#[inline]
fn convert_pixel_row(src: &[u8], dst: &mut [u8], convert: fn([u8; 4]) -> [u8; 4]) {
    let (src_chunks, _) = src.as_chunks::<4>();
    let (dst_chunks, _) = dst.as_chunks_mut::<4>();
    for (spx, dpx) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        *dpx = convert(*spx);
    }
}

/// Converts packed straight RGBA8 pixel bytes into native-endian premultiplied Cairo `ARgb32` bytes.
pub fn rgba_to_cairo_argb32(rgba: &[u8]) -> Vec<u8> {
    let len = rgba.len() - (rgba.len() % 4);
    let mut out = vec![0_u8; len];
    convert_pixel_row(&rgba[..len], &mut out, premultiply_rgba_pixel);
    out
}

/// Converts packed native-endian premultiplied Cairo `ARgb32` bytes into straight RGBA8 bytes.
///
/// Zero-alpha pixels map deterministically to `[0, 0, 0, 0]` without division by zero.
pub fn cairo_argb32_to_rgba(argb: &[u8]) -> Vec<u8> {
    let len = argb.len() - (argb.len() % 4);
    let mut out = vec![0_u8; len];
    convert_pixel_row(&argb[..len], &mut out, unpremultiply_argb32_pixel);
    out
}

fn write_rgba_to_cairo_strided(
    rgba: &[u8],
    width: usize,
    height: usize,
    dst: &mut [u8],
    dst_stride: usize,
) -> Result<(), String> {
    let src_row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "stage width overflow".to_string())?;
    let expected_src = src_row_bytes
        .checked_mul(height)
        .ok_or_else(|| "stage buffer overflow".to_string())?;
    if rgba.len() != expected_src {
        return Err(format!(
            "stage RGBA buffer length mismatch: expected {expected_src}, got {}",
            rgba.len()
        ));
    }
    let expected_dst = dst_stride
        .checked_mul(height)
        .ok_or_else(|| "Cairo stride overflow".to_string())?;
    if dst.len() < expected_dst || dst_stride < src_row_bytes {
        return Err("Cairo destination buffer smaller than required stride".to_string());
    }

    for y in 0..height {
        let src_row = &rgba[y * src_row_bytes..(y + 1) * src_row_bytes];
        let dst_row = &mut dst[y * dst_stride..y * dst_stride + src_row_bytes];
        convert_pixel_row(src_row, dst_row, premultiply_rgba_pixel);
    }
    Ok(())
}

fn read_cairo_strided_to_rgba(
    src: &[u8],
    width: usize,
    height: usize,
    src_stride: usize,
) -> Result<Vec<u8>, String> {
    let dst_row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "HUD width overflow".to_string())?;
    let expected_dst = dst_row_bytes
        .checked_mul(height)
        .ok_or_else(|| "HUD buffer overflow".to_string())?;
    let expected_src = src_stride
        .checked_mul(height)
        .ok_or_else(|| "Cairo stride overflow".to_string())?;
    if src.len() < expected_src || src_stride < dst_row_bytes {
        return Err("Cairo source surface buffer smaller than expected".to_string());
    }

    let mut out = vec![0_u8; expected_dst];
    for y in 0..height {
        let src_row = &src[y * src_stride..y * src_stride + dst_row_bytes];
        let dst_row = &mut out[y * dst_row_bytes..(y + 1) * dst_row_bytes];
        convert_pixel_row(src_row, dst_row, unpremultiply_argb32_pixel);
    }
    Ok(out)
}

/// Returns the pixel-space rectangle inside `layout.stage_box` reserved for the 3D MagLev cube viewport.
pub fn stage_cube_rect(layout: &VideoCanvasLayout, aspect: VideoAspectMode) -> VideoLayoutRect {
    match aspect {
        VideoAspectMode::Landscape => {
            let cube_area_w = (f64::from(layout.stage_box.width) * 0.62).round() as i32;
            VideoLayoutRect {
                x: layout.stage_box.x + 4,
                y: layout.stage_box.y + 4,
                width: (cube_area_w - 8).max(1),
                height: (layout.stage_box.height - 8).max(1),
            }
        }
        VideoAspectMode::Portrait => {
            let cube_y = layout.stage_box.y + 124;
            let cube_h = (layout.stage_box.height - 132).max(1);
            VideoLayoutRect {
                x: layout.stage_box.x + 4,
                y: cube_y,
                width: (layout.stage_box.width - 8).max(1),
                height: cube_h,
            }
        }
    }
}

/// Localized static HUD copy strings for 16:9 / 9:16 offscreen solve video rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudLocaleCopy {
    pub watermark: &'static str,
    pub live_timer_heading: &'static str,
    pub gl_fallback_title: &'static str,
    pub gl_fallback_subtitle: &'static str,
    pub scramble_heading: &'static str,
    pub empty_scramble: &'static str,
    pub solution_heading: &'static str,
    pub empty_solution: &'static str,
}

/// Returns localized static HUD labels for `locale`.
pub const fn hud_locale_copy(locale: AppLocale) -> HudLocaleCopy {
    match locale {
        AppLocale::ZhCn => HudLocaleCopy {
            watermark: "素魔 SuMo · CubeBridge",
            live_timer_heading: "实时复原计时",
            gl_fallback_title: "3D OpenGL 离屏舞台不可用",
            gl_fallback_subtitle: "已自动保留实时计时、步数与公式高亮 HUD 画面",
            scramble_heading: "打乱步骤 (Scramble)",
            empty_scramble: "（无打乱公式）",
            solution_heading: "还原步骤 (Solution)",
            empty_solution: "（无还原步骤）",
        },
        AppLocale::EnUs => HudLocaleCopy {
            watermark: "SuMo · CubeBridge",
            live_timer_heading: "Live Solve Timer",
            gl_fallback_title: "3D OpenGL Offscreen Stage Unavailable",
            gl_fallback_subtitle: "Live timer, move count, and highlighted notation HUD preserved",
            scramble_heading: "Scramble",
            empty_scramble: "(No scramble)",
            solution_heading: "Solution",
            empty_solution: "(No solution moves)",
        },
    }
}

/// Formats the header playback speed tag for the HUD video frame.
pub fn format_hud_playback_speed(playback_speed: f64, locale: AppLocale) -> String {
    let speed_val = format_speed_value(playback_speed);
    match locale {
        AppLocale::ZhCn => format!("回放 {speed_val}x"),
        AppLocale::EnUs => format!("Playback {speed_val}x"),
    }
}

/// Formats the landscape move counter line (`步数  x / y` or `Moves  x / y`).
pub fn format_hud_moves_line(completed: usize, total: usize, locale: AppLocale) -> String {
    match locale {
        AppLocale::ZhCn => format!("步数  {completed} / {total}"),
        AppLocale::EnUs => format!("Moves  {completed} / {total}"),
    }
}

/// Formats the landscape TPS speed line (`手速  x.xx TPS` or `Speed  x.xx TPS`).
pub fn format_hud_tps_line(tps: &str, locale: AppLocale) -> String {
    match locale {
        AppLocale::ZhCn => format!("手速  {tps} TPS"),
        AppLocale::EnUs => format!("Speed  {tps} TPS"),
    }
}

/// Formats the landscape active-move badge (`当前步：R` or `Current: R`).
pub fn format_hud_active_move_badge(token: &str, locale: AppLocale) -> String {
    match locale {
        AppLocale::ZhCn => format!("当前步：{token}"),
        AppLocale::EnUs => format!("Current: {token}"),
    }
}

/// Formats the portrait single-line telemetry summary.
pub fn format_hud_portrait_stats(
    completed: usize,
    total: usize,
    tps: &str,
    active_token: Option<&str>,
    locale: AppLocale,
) -> String {
    let mut line = match locale {
        AppLocale::ZhCn => format!("步数 {completed}/{total}   ·   {tps} TPS"),
        AppLocale::EnUs => format!("Moves {completed}/{total}   ·   {tps} TPS"),
    };
    if let Some(token) = active_token {
        match locale {
            AppLocale::ZhCn => line.push_str(&format!("   ·   当前步 {token}")),
            AppLocale::EnUs => line.push_str(&format!("   ·   Current {token}")),
        }
    }
    line
}

/// Formats the caption card solution header with optional inspection moves.
pub fn format_hud_solution_header(inspection: Option<&str>, locale: AppLocale) -> String {
    let copy = hud_locale_copy(locale);
    let insp_suffix = inspection
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| match locale {
            AppLocale::ZhCn => format!("（观察起手：{s}）"),
            AppLocale::EnUs => format!(" (Inspection: {s})"),
        })
        .unwrap_or_default();
    format!("{}{insp_suffix}", copy.solution_heading)
}

/// Composites a complete 16:9 or 9:16 HUD solve video frame using Cairo + Pango and returns
/// straight RGBA8 pixel bytes (`layout.width * layout.height * 4`).
#[allow(clippy::too_many_arguments)]
pub fn render_hud_frame_rgba(
    job: &VideoExportJob,
    sample: &TimelineSample,
    solution_tokens: &[String],
    layout: &VideoCanvasLayout,
    aspect: VideoAspectMode,
    theme: VideoThemeMode,
    playback_speed: f64,
    locale: AppLocale,
    stage_rgba: Option<(&[u8], i32, i32)>,
) -> Result<Vec<u8>, String> {
    if layout.width <= 0 || layout.height <= 0 {
        return Err(format!(
            "invalid HUD canvas dimensions: {}x{}",
            layout.width, layout.height
        ));
    }

    let stage_surface = if let Some((pixels, sw, sh)) = stage_rgba {
        if sw <= 0 || sh <= 0 {
            return Err(format!("invalid 3D stage dimensions: {sw}x{sh}"));
        }
        let stride = cairo::Format::ARgb32
            .stride_for_width(sw as u32)
            .map_err(|err| format!("failed to compute Cairo stride: {err}"))?;
        let stride_usize =
            usize::try_from(stride).map_err(|_| "negative Cairo stride".to_string())?;
        let sh_usize = usize::try_from(sh).map_err(|_| "negative stage height".to_string())?;
        let sw_usize = usize::try_from(sw).map_err(|_| "negative stage width".to_string())?;
        let mut argb_buf = vec![0_u8; stride_usize * sh_usize];
        write_rgba_to_cairo_strided(pixels, sw_usize, sh_usize, &mut argb_buf, stride_usize)?;
        let surf =
            cairo::ImageSurface::create_for_data(argb_buf, cairo::Format::ARgb32, sw, sh, stride)
                .map_err(|err| format!("failed to create stage Cairo surface: {err}"))?;
        Some((surf, sw, sh))
    } else {
        None
    };

    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, layout.width, layout.height)
        .map_err(|err| format!("failed to create HUD Cairo surface: {err}"))?;

    {
        let cr = cairo::Context::new(&surface)
            .map_err(|err| format!("failed to create Cairo context: {err}"))?;
        let colors = HudColors::for_theme(theme);

        // 1. Crisp background
        cr.set_source_rgb(colors.bg.0, colors.bg.1, colors.bg.2);
        cr.paint().map_err(|err| err.to_string())?;

        // 2. Top Header Bar
        draw_header_bar(
            &cr,
            job,
            layout.header_box,
            aspect,
            playback_speed,
            locale,
            &colors,
        )?;

        // 3. Main 3D Stage Card + Live Telemetry HUD
        draw_stage_card(
            &cr,
            sample,
            solution_tokens.len(),
            layout,
            aspect,
            locale,
            &colors,
            stage_surface.as_ref().map(|(s, w, h)| (s, *w, *h)),
        )?;

        // 4. Bottom Scramble + Wrapped Step-Highlighted Solution Card
        draw_caption_card(
            &cr,
            job,
            sample,
            solution_tokens,
            layout.caption_box,
            aspect,
            theme,
            locale,
            &colors,
        )?;
    }

    surface.flush();
    let w = usize::try_from(layout.width).map_err(|_| "invalid HUD width".to_string())?;
    let h = usize::try_from(layout.height).map_err(|_| "invalid HUD height".to_string())?;
    let stride =
        usize::try_from(surface.stride()).map_err(|_| "invalid HUD surface stride".to_string())?;

    let mut result = Ok(Vec::new());
    surface
        .with_data(|data| {
            result = read_cairo_strided_to_rgba(data, w, h, stride);
        })
        .map_err(|err| format!("failed to read Cairo surface pixels: {err}"))?;
    result
}

fn draw_header_bar(
    cr: &cairo::Context,
    job: &VideoExportJob,
    header: VideoLayoutRect,
    aspect: VideoAspectMode,
    playback_speed: f64,
    locale: AppLocale,
    colors: &HudColors,
) -> Result<(), String> {
    draw_card(cr, header, 14.0, colors)?;

    let hx = f64::from(header.x);
    let hy = f64::from(header.y);
    let hw = f64::from(header.width);
    let hh = f64::from(header.height);

    let copy = hud_locale_copy(locale);
    let watermark_text = copy.watermark;
    let watermark_layout = create_text_layout(
        cr,
        watermark_text,
        MONO_FONT_FAMILY,
        pango::Weight::Bold,
        13.0,
    );
    let (wm_w, _) = watermark_layout.pixel_size();
    let left_max_w = (hw - 40.0 - f64::from(wm_w) - 20.0).max(120.0);

    let title_px = if aspect == VideoAspectMode::Portrait {
        22.0
    } else {
        20.0
    };
    let title_text = if job.title.trim().is_empty() {
        "SuMo · CubeBridge"
    } else {
        job.title.trim()
    };
    draw_pango_text(
        cr,
        title_text,
        UI_FONT_FAMILY,
        pango::Weight::Bold,
        title_px,
        colors.text_primary,
        hx + 20.0,
        hy + hh * 0.36,
        TextHAlign::Left,
        TextVAlign::Middle,
        Some(left_max_w),
    )?;

    let speed_str = format_hud_playback_speed(playback_speed, locale);
    let mut sub_parts = Vec::with_capacity(3);
    if !job.subtitle.trim().is_empty() {
        sub_parts.push(job.subtitle.trim().to_string());
    }
    if !job.date_label.trim().is_empty() {
        sub_parts.push(job.date_label.trim().to_string());
    }
    sub_parts.push(speed_str);
    let sub_text = sub_parts.join(" · ");

    draw_pango_text(
        cr,
        &sub_text,
        UI_FONT_FAMILY,
        pango::Weight::Medium,
        13.0,
        colors.text_muted,
        hx + 20.0,
        hy + hh * 0.72,
        TextHAlign::Left,
        TextVAlign::Middle,
        Some(left_max_w),
    )?;

    draw_pango_text(
        cr,
        watermark_text,
        MONO_FONT_FAMILY,
        pango::Weight::Bold,
        13.0,
        colors.accent_blue,
        hx + hw - 20.0,
        hy + hh * 0.5,
        TextHAlign::Right,
        TextVAlign::Middle,
        None,
    )?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_stage_card(
    cr: &cairo::Context,
    sample: &TimelineSample,
    total_moves: usize,
    layout: &VideoCanvasLayout,
    aspect: VideoAspectMode,
    locale: AppLocale,
    colors: &HudColors,
    stage_surface: Option<(&cairo::ImageSurface, i32, i32)>,
) -> Result<(), String> {
    let copy = hud_locale_copy(locale);
    let stage = layout.stage_box;
    draw_card(cr, stage, 16.0, colors)?;

    let cube_rect = stage_cube_rect(layout, aspect);
    if let Some((surf, sw, sh)) = stage_surface {
        paint_stage_surface(cr, stage, cube_rect, surf, sw, sh)?;
    } else {
        draw_stage_gl_fallback(cr, cube_rect, copy, colors)?;
    }
    // Re-stroke stage border cleanly over painted edge
    stroke_card_border(cr, stage, 16.0, colors)?;

    let live_time = format_timer_ms(Some(sample.display_elapsed_ms), SolvePenalty::Ok);
    let tps = if sample.display_elapsed_ms > 100 {
        format!(
            "{:.2}",
            (sample.completed_moves as f64) / (sample.display_elapsed_ms as f64 / 1000.0)
        )
    } else {
        "0.00".to_string()
    };
    let timer_color = if sample.active_move_token.is_some() {
        colors.accent_blue
    } else {
        colors.text_primary
    };

    let sx = f64::from(stage.x);
    let sy = f64::from(stage.y);
    let sw = f64::from(stage.width);

    match aspect {
        VideoAspectMode::Landscape => {
            let cube_area_w = (sw * 0.62).round();
            let hud_x = sx + cube_area_w + 24.0;
            let hud_max_w = (sx + sw - hud_x - 20.0).max(160.0);

            draw_pango_text(
                cr,
                copy.live_timer_heading,
                UI_FONT_FAMILY,
                pango::Weight::Semibold,
                13.0,
                colors.text_muted,
                hud_x,
                sy + 68.0,
                TextHAlign::Left,
                TextVAlign::Top,
                Some(hud_max_w),
            )?;

            draw_pango_text(
                cr,
                &live_time,
                MONO_FONT_FAMILY,
                pango::Weight::Bold,
                72.0,
                timer_color,
                hud_x,
                sy + 92.0,
                TextHAlign::Left,
                TextVAlign::Top,
                Some(hud_max_w),
            )?;

            draw_pango_text(
                cr,
                &format_hud_moves_line(sample.completed_moves, total_moves, locale),
                MONO_FONT_FAMILY,
                pango::Weight::Semibold,
                18.0,
                colors.text_primary,
                hud_x,
                sy + 195.0,
                TextHAlign::Left,
                TextVAlign::Top,
                Some(hud_max_w),
            )?;

            draw_pango_text(
                cr,
                &format_hud_tps_line(&tps, locale),
                MONO_FONT_FAMILY,
                pango::Weight::Semibold,
                18.0,
                colors.text_primary,
                hud_x,
                sy + 230.0,
                TextHAlign::Left,
                TextVAlign::Top,
                Some(hud_max_w),
            )?;

            if let Some(ref token) = sample.active_move_token {
                let badge_text = format_hud_active_move_badge(token, locale);
                let badge_layout = create_text_layout(
                    cr,
                    &badge_text,
                    MONO_FONT_FAMILY,
                    pango::Weight::Bold,
                    17.0,
                );
                let (tw, _) = badge_layout.pixel_size();
                let badge_w = f64::from(tw + 32).clamp(148.0, hud_max_w);
                draw_rounded_rect(cr, hud_x, sy + 276.0, badge_w, 38.0, 10.0);
                cr.set_source_rgb(
                    colors.accent_blue.0,
                    colors.accent_blue.1,
                    colors.accent_blue.2,
                );
                cr.fill().map_err(|err| err.to_string())?;

                draw_pango_text(
                    cr,
                    &badge_text,
                    MONO_FONT_FAMILY,
                    pango::Weight::Bold,
                    17.0,
                    (1.0, 1.0, 1.0),
                    hud_x + 16.0,
                    sy + 295.0,
                    TextHAlign::Left,
                    TextVAlign::Middle,
                    Some(badge_w - 24.0),
                )?;
            }
        }
        VideoAspectMode::Portrait => {
            let center_x = sx + sw * 0.5;
            draw_pango_text(
                cr,
                &live_time,
                MONO_FONT_FAMILY,
                pango::Weight::Bold,
                66.0,
                timer_color,
                center_x,
                sy + 22.0,
                TextHAlign::Center,
                TextVAlign::Top,
                Some(sw - 32.0),
            )?;

            let stats_line = format_hud_portrait_stats(
                sample.completed_moves,
                total_moves,
                &tps,
                sample.active_move_token.as_deref(),
                locale,
            );
            draw_pango_text(
                cr,
                &stats_line,
                MONO_FONT_FAMILY,
                pango::Weight::Semibold,
                15.0,
                colors.text_muted,
                center_x,
                sy + 98.0,
                TextHAlign::Center,
                TextVAlign::Top,
                Some(sw - 32.0),
            )?;
        }
    }

    Ok(())
}

fn paint_stage_surface(
    cr: &cairo::Context,
    stage_box: VideoLayoutRect,
    cube_rect: VideoLayoutRect,
    surface: &cairo::ImageSurface,
    sw: i32,
    sh: i32,
) -> Result<(), String> {
    let scale = (f64::from(cube_rect.width) / f64::from(sw))
        .min(f64::from(cube_rect.height) / f64::from(sh));
    let drawn_w = f64::from(sw) * scale;
    let drawn_h = f64::from(sh) * scale;
    let dst_x = f64::from(cube_rect.x) + (f64::from(cube_rect.width) - drawn_w) * 0.5;
    let dst_y = f64::from(cube_rect.y) + (f64::from(cube_rect.height) - drawn_h) * 0.5;

    cr.save().map_err(|err| err.to_string())?;
    draw_rounded_rect(
        cr,
        f64::from(stage_box.x) + 1.5,
        f64::from(stage_box.y) + 1.5,
        f64::from(stage_box.width) - 3.0,
        f64::from(stage_box.height) - 3.0,
        14.5,
    );
    cr.clip();
    cr.translate(dst_x, dst_y);
    cr.scale(scale, scale);
    cr.set_source_surface(surface, 0.0, 0.0)
        .map_err(|err| err.to_string())?;
    cr.paint().map_err(|err| err.to_string())?;
    cr.restore().map_err(|err| err.to_string())?;
    Ok(())
}

fn draw_stage_gl_fallback(
    cr: &cairo::Context,
    cube_rect: VideoLayoutRect,
    copy: HudLocaleCopy,
    colors: &HudColors,
) -> Result<(), String> {
    let pad = 28.0;
    let box_w = (f64::from(cube_rect.width) - pad * 2.0).max(160.0);
    let box_h = (f64::from(cube_rect.height) - pad * 2.0).clamp(96.0, 180.0);
    let bx = f64::from(cube_rect.x) + (f64::from(cube_rect.width) - box_w) * 0.5;
    let by = f64::from(cube_rect.y) + (f64::from(cube_rect.height) - box_h) * 0.5;

    draw_rounded_rect(cr, bx, by, box_w, box_h, 14.0);
    cr.set_source_rgb(
        colors.fallback_panel.0,
        colors.fallback_panel.1,
        colors.fallback_panel.2,
    );
    cr.fill_preserve().map_err(|err| err.to_string())?;
    cr.set_source_rgb(
        colors.card_border.0,
        colors.card_border.1,
        colors.card_border.2,
    );
    cr.set_line_width(1.2);
    cr.stroke().map_err(|err| err.to_string())?;

    let cx = bx + box_w * 0.5;
    draw_pango_text(
        cr,
        copy.gl_fallback_title,
        UI_FONT_FAMILY,
        pango::Weight::Bold,
        16.0,
        colors.text_primary,
        cx,
        by + box_h * 0.38,
        TextHAlign::Center,
        TextVAlign::Middle,
        Some(box_w - 32.0),
    )?;
    draw_pango_text(
        cr,
        copy.gl_fallback_subtitle,
        UI_FONT_FAMILY,
        pango::Weight::Medium,
        13.0,
        colors.text_muted,
        cx,
        by + box_h * 0.64,
        TextHAlign::Center,
        TextVAlign::Middle,
        Some(box_w - 32.0),
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_caption_card(
    cr: &cairo::Context,
    job: &VideoExportJob,
    sample: &TimelineSample,
    solution_tokens: &[String],
    caption: VideoLayoutRect,
    aspect: VideoAspectMode,
    theme: VideoThemeMode,
    locale: AppLocale,
    colors: &HudColors,
) -> Result<(), String> {
    let copy = hud_locale_copy(locale);
    draw_card(cr, caption, 16.0, colors)?;

    let inner_x = f64::from(caption.x) + 22.0;
    let inner_w = f64::from(caption.width) - 44.0;
    let cy = f64::from(caption.y);
    let is_portrait = aspect == VideoAspectMode::Portrait;

    // Section A: Scramble
    draw_pango_text(
        cr,
        copy.scramble_heading,
        UI_FONT_FAMILY,
        pango::Weight::Bold,
        13.0,
        colors.scramble_green,
        inner_x,
        cy + 16.0,
        TextHAlign::Left,
        TextVAlign::Top,
        Some(inner_w),
    )?;

    let scramble_text = if job.scramble.trim().is_empty() {
        copy.empty_scramble
    } else {
        job.scramble.trim()
    };
    let scramble_px = if is_portrait { 17.0 } else { 15.0 };
    if is_portrait {
        let words: Vec<&str> = scramble_text.split_whitespace().collect();
        if words.len() > 1 {
            let mid = words.len().div_ceil(2);
            let line1 = words[..mid].join(" ");
            let line2 = words[mid..].join(" ");
            draw_pango_text(
                cr,
                &line1,
                MONO_FONT_FAMILY,
                pango::Weight::Semibold,
                scramble_px,
                colors.text_primary,
                inner_x,
                cy + 38.0,
                TextHAlign::Left,
                TextVAlign::Top,
                Some(inner_w),
            )?;
            if !line2.is_empty() {
                draw_pango_text(
                    cr,
                    &line2,
                    MONO_FONT_FAMILY,
                    pango::Weight::Semibold,
                    scramble_px,
                    colors.text_primary,
                    inner_x,
                    cy + 62.0,
                    TextHAlign::Left,
                    TextVAlign::Top,
                    Some(inner_w),
                )?;
            }
        } else {
            draw_pango_text(
                cr,
                scramble_text,
                MONO_FONT_FAMILY,
                pango::Weight::Semibold,
                scramble_px,
                colors.text_primary,
                inner_x,
                cy + 38.0,
                TextHAlign::Left,
                TextVAlign::Top,
                Some(inner_w),
            )?;
        }
    } else {
        draw_pango_text(
            cr,
            scramble_text,
            MONO_FONT_FAMILY,
            pango::Weight::Semibold,
            scramble_px,
            colors.text_primary,
            inner_x,
            cy + 38.0,
            TextHAlign::Left,
            TextVAlign::Top,
            Some(inner_w),
        )?;
    }

    // Divider
    let sol_header_y = cy + if is_portrait { 98.0 } else { 68.0 };
    cr.set_source_rgb(
        colors.card_border.0,
        colors.card_border.1,
        colors.card_border.2,
    );
    cr.set_line_width(1.2);
    cr.move_to(inner_x, sol_header_y - 8.0);
    cr.line_to(inner_x + inner_w, sol_header_y - 8.0);
    cr.stroke().map_err(|err| err.to_string())?;

    // Section B: Solution header + wrapped move tokens
    let sol_title = format_hud_solution_header(job.inspection.as_deref(), locale);
    draw_pango_text(
        cr,
        &sol_title,
        UI_FONT_FAMILY,
        pango::Weight::Bold,
        13.0,
        colors.accent_blue,
        inner_x,
        sol_header_y,
        TextHAlign::Left,
        TextVAlign::Top,
        Some(inner_w),
    )?;

    draw_wrapped_move_tokens(
        cr,
        solution_tokens,
        inner_x,
        sol_header_y + 24.0,
        inner_w,
        if is_portrait { 7 } else { 3 },
        sample.active_move_index,
        sample.completed_moves,
        theme,
        if is_portrait { 16.0 } else { 15.0 },
        copy.empty_solution,
        colors,
    )?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_wrapped_move_tokens(
    cr: &cairo::Context,
    tokens: &[String],
    x: f64,
    y: f64,
    max_width: f64,
    max_lines: usize,
    active_idx: Option<usize>,
    completed_count: usize,
    _theme: VideoThemeMode,
    font_size: f64,
    empty_solution_text: &str,
    colors: &HudColors,
) -> Result<(), String> {
    if tokens.is_empty() {
        draw_pango_text(
            cr,
            empty_solution_text,
            MONO_FONT_FAMILY,
            pango::Weight::Medium,
            font_size,
            colors.text_muted,
            x,
            y + 4.0,
            TextHAlign::Left,
            TextVAlign::Top,
            Some(max_width),
        )?;
        return Ok(());
    }

    let line_h = font_size + 11.0;
    let gap_x = 8.0;
    let mut cur_x = x;
    let mut cur_y = y + line_h * 0.5;
    let mut line_no = 1usize;

    for (idx, tok) in tokens.iter().enumerate() {
        let tok_layout =
            create_text_layout(cr, tok, MONO_FONT_FAMILY, pango::Weight::Bold, font_size);
        let (tw, th) = tok_layout.pixel_size();
        let pill_w = f64::from(tw) + 12.0;

        if cur_x + pill_w > x + max_width && cur_x > x {
            line_no += 1;
            if line_no > max_lines {
                draw_pango_text(
                    cr,
                    "…",
                    MONO_FONT_FAMILY,
                    pango::Weight::Bold,
                    font_size,
                    colors.text_muted,
                    cur_x.min(x + max_width - 18.0),
                    cur_y,
                    TextHAlign::Left,
                    TextVAlign::Middle,
                    None,
                )?;
                break;
            }
            cur_x = x;
            cur_y += line_h;
        }

        let is_active = active_idx == Some(idx);
        let is_done = idx < completed_count;

        let text_color = if is_active {
            draw_rounded_rect(
                cr,
                cur_x - 2.0,
                cur_y - font_size * 0.5 - 4.0,
                pill_w + 4.0,
                font_size + 8.0,
                6.0,
            );
            cr.set_source_rgb(
                colors.accent_blue.0,
                colors.accent_blue.1,
                colors.accent_blue.2,
            );
            cr.fill().map_err(|err| err.to_string())?;
            (1.0, 1.0, 1.0)
        } else if is_done {
            draw_rounded_rect(
                cr,
                cur_x,
                cur_y - font_size * 0.5 - 3.0,
                pill_w,
                font_size + 6.0,
                5.0,
            );
            cr.set_source_rgba(
                colors.done_fill.0,
                colors.done_fill.1,
                colors.done_fill.2,
                colors.done_fill.3,
            );
            cr.fill().map_err(|err| err.to_string())?;
            colors.done_text
        } else {
            colors.pending_text
        };

        cr.set_source_rgb(text_color.0, text_color.1, text_color.2);
        cr.move_to(cur_x + 6.0, cur_y - f64::from(th) * 0.5);
        pangocairo::functions::show_layout(cr, &tok_layout);

        cur_x += pill_w + gap_x;
    }

    Ok(())
}

fn draw_card(
    cr: &cairo::Context,
    rect: VideoLayoutRect,
    radius: f64,
    colors: &HudColors,
) -> Result<(), String> {
    draw_rounded_rect(
        cr,
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.width),
        f64::from(rect.height),
        radius,
    );
    cr.set_source_rgb(colors.card_fill.0, colors.card_fill.1, colors.card_fill.2);
    cr.fill().map_err(|err| err.to_string())?;
    stroke_card_border(cr, rect, radius, colors)
}

fn stroke_card_border(
    cr: &cairo::Context,
    rect: VideoLayoutRect,
    radius: f64,
    colors: &HudColors,
) -> Result<(), String> {
    draw_rounded_rect(
        cr,
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.width),
        f64::from(rect.height),
        radius,
    );
    cr.set_source_rgb(
        colors.card_border.0,
        colors.card_border.1,
        colors.card_border.2,
    );
    cr.set_line_width(1.5);
    cr.stroke().map_err(|err| err.to_string())
}

fn draw_rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let radius = r.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - radius, y + radius, radius, -PI / 2.0, 0.0);
    cr.arc(x + w - radius, y + h - radius, radius, 0.0, PI / 2.0);
    cr.arc(x + radius, y + h - radius, radius, PI / 2.0, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

fn create_text_layout(
    cr: &cairo::Context,
    text: &str,
    family: &str,
    weight: pango::Weight,
    px_size: f64,
) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut desc = pango::FontDescription::from_string(family);
    desc.set_weight(weight);
    desc.set_absolute_size(px_size * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_text(text);
    layout
}

#[allow(clippy::too_many_arguments)]
fn draw_pango_text(
    cr: &cairo::Context,
    text: &str,
    family: &str,
    weight: pango::Weight,
    px_size: f64,
    color: (f64, f64, f64),
    x: f64,
    y: f64,
    halign: TextHAlign,
    valign: TextVAlign,
    max_width_px: Option<f64>,
) -> Result<(), String> {
    let layout = create_text_layout(cr, text, family, weight, px_size);
    if let Some(max_w) = max_width_px {
        if max_w > 4.0 {
            let (tw, _) = layout.pixel_size();
            if f64::from(tw) > max_w {
                let pango_w = (max_w * f64::from(pango::SCALE)).round() as i32;
                layout.set_width(pango_w);
                layout.set_ellipsize(pango::EllipsizeMode::End);
            }
        }
    }

    let (tw, th) = layout.pixel_size();
    let draw_x = match halign {
        TextHAlign::Left => x,
        TextHAlign::Center => x - f64::from(tw) * 0.5,
        TextHAlign::Right => x - f64::from(tw),
    };
    let draw_y = match valign {
        TextVAlign::Top => y,
        TextVAlign::Middle => y - f64::from(th) * 0.5,
    };

    cr.set_source_rgb(color.0, color.1, color.2);
    cr.move_to(draw_x, draw_y);
    pangocairo::functions::show_layout(cr, &layout);
    Ok(())
}

fn format_speed_value(speed: f64) -> String {
    if (speed - 0.25).abs() < 0.01 {
        "0.25".to_string()
    } else if (speed - 0.5).abs() < 0.01 {
        "0.5".to_string()
    } else if (speed - 1.0).abs() < 0.01 {
        "1.0".to_string()
    } else {
        format!("{speed:.2}")
    }
}

struct ActiveExportState {
    pipe: Option<FfmpegVideoPipe>,
    frame_tx: async_channel::Sender<Vec<u8>>,
    idle_source: Option<glib::SourceId>,
    export_gen: u64,
    frame_idx: usize,
    total_frames: usize,
    fps: u32,
    aspect: VideoAspectMode,
    theme: VideoThemeMode,
    speed: f64,
    layout: VideoCanvasLayout,
    stage_rect: VideoLayoutRect,
    clear_rgba: [f32; 4],
    timeline: SolveVideoTimeline,
    states_by_step: Vec<CubeState>,
    scene: MaglevSceneState,
    output_path: PathBuf,
    cancelled: bool,
}

struct ExportDialogCtx {
    locale: AppLocale,
    job: VideoExportJob,
    cube3d: Cube3dWidget,
    dialog_toast_weak: glib::WeakRef<adw::ToastOverlay>,
    parent_toast_weak: glib::WeakRef<adw::ToastOverlay>,

    aspect: Cell<VideoAspectMode>,
    theme: Cell<VideoThemeMode>,
    speed: Cell<f64>,
    fps: Cell<u32>,
    format: Cell<VideoOutputFormat>,
    ffmpeg_ready: Cell<bool>,
    next_export_gen: Cell<u64>,

    ffmpeg_banner: gtk4::Box,
    settings_card: gtk4::Box,
    summary_meta_lbl: gtk4::Label,
    progress_card: gtk4::Box,
    progress_bar: gtk4::ProgressBar,
    progress_status_lbl: gtk4::Label,
    start_btn: gtk4::Button,
    cancel_export_btn: gtk4::Button,

    active_export: RefCell<Option<ActiveExportState>>,
}

/// Presents the 16:9 / 9:16 offline HUD solve video export modal dialog over `parent`.
pub fn open_video_export_dialog(
    parent: &adw::ApplicationWindow,
    toast_overlay: &adw::ToastOverlay,
    cube3d: Cube3dWidget,
    job: VideoExportJob,
    locale: AppLocale,
) {
    let default_theme = if adw::StyleManager::default().is_dark() {
        VideoThemeMode::Dark
    } else {
        VideoThemeMode::Light
    };

    let dialog = adw::Dialog::new();
    dialog.set_title(tr(locale, "导出 3D 复原视频", "Export 3D Solve Video"));
    dialog.set_content_width(540);
    dialog.set_content_height(610);
    dialog.set_can_close(true);

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(true);

    let close_btn = gtk4::Button::with_label(sumo_core::t("common.close", locale));
    close_btn.add_css_class("sumo-btn-ghost");
    {
        let dw = dialog.downgrade();
        close_btn.connect_clicked(move |_| {
            if let Some(d) = dw.upgrade() {
                d.close();
            }
        });
    }
    header.pack_start(&close_btn);
    toolbar.add_top_bar(&header);

    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_top(14);
    body.set_margin_bottom(16);
    body.set_margin_start(16);
    body.set_margin_end(16);

    // 1. FFmpeg detection warning banner (shown inline when ffmpeg is absent)
    let ffmpeg_banner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    ffmpeg_banner.add_css_class("sumo-card");

    let warn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let warn_icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
    warn_icon.add_css_class("sumo-validation-err");
    warn_row.append(&warn_icon);

    let warn_title = gtk4::Label::new(Some(tr(
        locale,
        "未检测到 ffmpeg，无法编码导出视频。请先在终端安装：",
        "ffmpeg was not found in PATH. Install it first in your terminal:",
    )));
    warn_title.add_css_class("sumo-validation-err");
    warn_title.set_wrap(true);
    warn_title.set_xalign(0.0);
    warn_title.set_hexpand(true);
    warn_row.append(&warn_title);
    ffmpeg_banner.append(&warn_row);

    let cmd_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cmd_label = gtk4::Label::new(Some("sudo apt install ffmpeg"));
    cmd_label.add_css_class("sumo-formula-strip");
    cmd_label.set_selectable(true);
    cmd_label.set_hexpand(true);
    cmd_label.set_xalign(0.0);
    cmd_row.append(&cmd_label);

    let recheck_btn = gtk4::Button::with_label(tr(locale, "重新检测", "Re-check"));
    recheck_btn.add_css_class("sumo-btn-ghost");
    cmd_row.append(&recheck_btn);
    ffmpeg_banner.append(&cmd_row);
    body.append(&ffmpeg_banner);

    // 2. Job Summary Card
    let summary_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    summary_card.add_css_class("sumo-card");

    let title_lbl = gtk4::Label::new(Some(&job.title));
    title_lbl.add_css_class("title-4");
    title_lbl.set_xalign(0.0);
    title_lbl.set_wrap(true);
    summary_card.append(&title_lbl);

    let sub_lbl = gtk4::Label::new(Some(&format!("{} · {}", job.subtitle, job.date_label)));
    sub_lbl.add_css_class("caption");
    sub_lbl.add_css_class("sumo-secondary");
    sub_lbl.set_xalign(0.0);
    sub_lbl.set_wrap(true);
    summary_card.append(&sub_lbl);

    let summary_meta_lbl = gtk4::Label::new(None);
    summary_meta_lbl.add_css_class("sumo-pill");
    summary_meta_lbl.add_css_class("sumo-pill-accent");
    summary_meta_lbl.set_halign(gtk4::Align::Start);
    summary_card.append(&summary_meta_lbl);

    let scramble_preview = if job.scramble.trim().is_empty() {
        tr(locale, "打乱：无", "Scramble: None").to_string()
    } else {
        format!(
            "{}: {}",
            tr(locale, "打乱", "Scramble"),
            job.scramble.trim()
        )
    };
    let scramble_lbl = gtk4::Label::new(Some(&scramble_preview));
    scramble_lbl.add_css_class("sumo-formula-strip");
    scramble_lbl.set_wrap(true);
    scramble_lbl.set_xalign(0.0);
    summary_card.append(&scramble_lbl);

    body.append(&summary_card);

    // 3. Settings Card (Aspect, Theme, Speed, FPS, Format)
    let settings_card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    settings_card.add_css_class("sumo-card");

    let (aspect_row, aspect_land_btn, aspect_port_btn) = build_segmented_pair_row(
        tr(locale, "画幅比例", "Aspect Ratio"),
        tr(locale, "16:9 横屏 (1280×720)", "16:9 Landscape"),
        tr(locale, "9:16 竖屏 (720×1280)", "9:16 Portrait"),
        true,
    );
    settings_card.append(&aspect_row);

    let (theme_row, theme_dark_btn, theme_light_btn) = build_segmented_pair_row(
        tr(locale, "HUD 画面主题", "HUD Theme"),
        tr(locale, "深色 Dark", "Dark"),
        tr(locale, "浅色 Light", "Light"),
        default_theme == VideoThemeMode::Dark,
    );
    settings_card.append(&theme_row);

    let (speed_row, speed_025_btn, speed_05_btn, speed_10_btn) = build_segmented_triple_row(
        tr(locale, "回放倍速", "Playback Speed"),
        "0.25x",
        "0.5x",
        "1.0x",
        2,
    );
    settings_card.append(&speed_row);

    let (fps_row, fps_30_btn, fps_60_btn) = build_segmented_pair_row(
        tr(locale, "视频帧率", "Frame Rate"),
        "30 fps",
        "60 fps",
        false,
    );
    settings_card.append(&fps_row);

    let (format_row, fmt_mp4_btn, fmt_webm_btn) = build_segmented_pair_row(
        tr(locale, "封装格式", "Container"),
        "MP4 (H.264)",
        "WebM (VP9)",
        true,
    );
    settings_card.append(&format_row);

    body.append(&settings_card);

    // 4. Progress & Status Card
    let progress_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    progress_card.add_css_class("sumo-card");
    progress_card.set_visible(false);

    let progress_status_lbl = gtk4::Label::new(None);
    progress_status_lbl.set_xalign(0.0);
    progress_status_lbl.set_wrap(true);
    progress_status_lbl.add_css_class("sumo-secondary");
    progress_card.append(&progress_status_lbl);

    let progress_bar = gtk4::ProgressBar::new();
    progress_bar.add_css_class("sumo-mini-progress");
    progress_bar.set_fraction(0.0);
    progress_card.append(&progress_bar);

    body.append(&progress_card);

    // 5. Bottom Actions
    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    action_row.set_halign(gtk4::Align::End);

    let cancel_export_btn = gtk4::Button::with_label(tr(locale, "取消导出", "Cancel Export"));
    cancel_export_btn.add_css_class("sumo-btn-danger");
    cancel_export_btn.set_visible(false);
    action_row.append(&cancel_export_btn);

    let start_btn = gtk4::Button::with_label(tr(locale, "选择保存位置并导出", "Export Video..."));
    start_btn.add_css_class("sumo-btn-primary");
    action_row.append(&start_btn);

    body.append(&action_row);

    scroll.set_child(Some(&body));
    toolbar.set_content(Some(&scroll));
    let dialog_toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar);

    let ctx = Rc::new(ExportDialogCtx {
        locale,
        job,
        cube3d,
        dialog_toast_weak,
        parent_toast_weak: toast_overlay.downgrade(),
        aspect: Cell::new(VideoAspectMode::Landscape),
        theme: Cell::new(default_theme),
        speed: Cell::new(1.0),
        fps: Cell::new(60),
        format: Cell::new(VideoOutputFormat::Mp4),
        ffmpeg_ready: Cell::new(false),
        next_export_gen: Cell::new(0),
        ffmpeg_banner,
        settings_card,
        summary_meta_lbl,
        progress_card,
        progress_bar,
        progress_status_lbl,
        start_btn: start_btn.clone(),
        cancel_export_btn: cancel_export_btn.clone(),
        active_export: RefCell::new(None),
    });

    refresh_ffmpeg_status(&ctx);
    refresh_summary_meta(&ctx);

    // Option toggle bindings
    {
        let ctx_w = Rc::downgrade(&ctx);
        aspect_land_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(c) = ctx_w.upgrade() {
                    c.aspect.set(VideoAspectMode::Landscape);
                }
            }
        });
    }
    {
        let ctx_w = Rc::downgrade(&ctx);
        aspect_port_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(c) = ctx_w.upgrade() {
                    c.aspect.set(VideoAspectMode::Portrait);
                }
            }
        });
    }
    {
        let ctx_w = Rc::downgrade(&ctx);
        theme_dark_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(c) = ctx_w.upgrade() {
                    c.theme.set(VideoThemeMode::Dark);
                }
            }
        });
    }
    {
        let ctx_w = Rc::downgrade(&ctx);
        theme_light_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(c) = ctx_w.upgrade() {
                    c.theme.set(VideoThemeMode::Light);
                }
            }
        });
    }
    for (btn, spd) in [
        (speed_025_btn, 0.25_f64),
        (speed_05_btn, 0.5_f64),
        (speed_10_btn, 1.0_f64),
    ] {
        let ctx_w = Rc::downgrade(&ctx);
        btn.connect_toggled(move |toggle| {
            if toggle.is_active() {
                if let Some(c) = ctx_w.upgrade() {
                    c.speed.set(spd);
                    refresh_summary_meta(&c);
                }
            }
        });
    }
    {
        let ctx_w = Rc::downgrade(&ctx);
        fps_30_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(c) = ctx_w.upgrade() {
                    c.fps.set(30);
                    refresh_summary_meta(&c);
                }
            }
        });
    }
    {
        let ctx_w = Rc::downgrade(&ctx);
        fps_60_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(c) = ctx_w.upgrade() {
                    c.fps.set(60);
                    refresh_summary_meta(&c);
                }
            }
        });
    }
    {
        let ctx_w = Rc::downgrade(&ctx);
        fmt_mp4_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(c) = ctx_w.upgrade() {
                    c.format.set(VideoOutputFormat::Mp4);
                }
            }
        });
    }
    {
        let ctx_w = Rc::downgrade(&ctx);
        fmt_webm_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(c) = ctx_w.upgrade() {
                    c.format.set(VideoOutputFormat::Webm);
                }
            }
        });
    }

    {
        let ctx_w = Rc::downgrade(&ctx);
        recheck_btn.connect_clicked(move |_| {
            if let Some(c) = ctx_w.upgrade() {
                refresh_ffmpeg_status(&c);
            }
        });
    }

    {
        let ctx_w = Rc::downgrade(&ctx);
        let parent_weak = parent.downgrade();
        start_btn.connect_clicked(move |_| {
            let Some(c) = ctx_w.upgrade() else {
                return;
            };
            let Some(win) = parent_weak.upgrade() else {
                return;
            };
            prompt_output_file_and_start(&c, &win);
        });
    }

    {
        let ctx_w = Rc::downgrade(&ctx);
        cancel_export_btn.connect_clicked(move |_| {
            if let Some(c) = ctx_w.upgrade() {
                cancel_active_export(&c, true);
            }
        });
    }

    {
        let keep = Rc::new(RefCell::new(Some(Rc::clone(&ctx))));
        dialog.connect_closed(move |_| {
            if let Some(c) = keep.borrow_mut().take() {
                cancel_active_export(&c, false);
            }
        });
    }

    dialog.present(Some(parent));
}

fn build_segmented_pair_row(
    label_text: &str,
    first_label: &str,
    second_label: &str,
    first_active: bool,
) -> (gtk4::Box, gtk4::ToggleButton, gtk4::ToggleButton) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let lbl = gtk4::Label::new(Some(label_text));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.add_css_class("sumo-secondary");
    row.append(&lbl);

    let seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    seg.add_css_class("sumo-segmented");

    let btn1 = gtk4::ToggleButton::with_label(first_label);
    btn1.add_css_class("sumo-seg-btn");
    btn1.add_css_class("sumo-mini-btn");
    btn1.set_active(first_active);

    let btn2 = gtk4::ToggleButton::with_label(second_label);
    btn2.add_css_class("sumo-seg-btn");
    btn2.add_css_class("sumo-mini-btn");
    btn2.set_group(Some(&btn1));
    btn2.set_active(!first_active);

    seg.append(&btn1);
    seg.append(&btn2);
    row.append(&seg);
    (row, btn1, btn2)
}

fn build_segmented_triple_row(
    label_text: &str,
    l1: &str,
    l2: &str,
    l3: &str,
    active_idx: usize,
) -> (
    gtk4::Box,
    gtk4::ToggleButton,
    gtk4::ToggleButton,
    gtk4::ToggleButton,
) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let lbl = gtk4::Label::new(Some(label_text));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.add_css_class("sumo-secondary");
    row.append(&lbl);

    let seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    seg.add_css_class("sumo-segmented");

    let btn1 = gtk4::ToggleButton::with_label(l1);
    btn1.add_css_class("sumo-seg-btn");
    btn1.add_css_class("sumo-mini-btn");

    let btn2 = gtk4::ToggleButton::with_label(l2);
    btn2.add_css_class("sumo-seg-btn");
    btn2.add_css_class("sumo-mini-btn");
    btn2.set_group(Some(&btn1));

    let btn3 = gtk4::ToggleButton::with_label(l3);
    btn3.add_css_class("sumo-seg-btn");
    btn3.add_css_class("sumo-mini-btn");
    btn3.set_group(Some(&btn1));

    btn1.set_active(active_idx == 0);
    btn2.set_active(active_idx == 1);
    btn3.set_active(active_idx == 2);

    seg.append(&btn1);
    seg.append(&btn2);
    seg.append(&btn3);
    row.append(&seg);
    (row, btn1, btn2, btn3)
}

fn refresh_ffmpeg_status(ctx: &Rc<ExportDialogCtx>) {
    let available = detect_ffmpeg_binary().is_ok();
    ctx.ffmpeg_ready.set(available);
    ctx.ffmpeg_banner.set_visible(!available);
    let exporting = ctx.active_export.borrow().is_some();
    ctx.start_btn.set_sensitive(available && !exporting);
}

fn refresh_summary_meta(ctx: &Rc<ExportDialogCtx>) {
    let speed = ctx.speed.get();
    let fps = ctx.fps.get();
    let timeline = build_solve_timeline(&ctx.job.solution, ctx.job.solve_duration_ms, speed);
    let total_frames = compute_total_frames(timeline.total_duration_ms, fps);
    let duration_sec = timeline.total_duration_ms as f64 / 1000.0;
    let move_count = timeline.moves.len();
    let summary = if ctx.locale == AppLocale::EnUs {
        format!("{move_count} moves · {duration_sec:.1}s video · {total_frames} frames @ {fps}fps")
    } else {
        format!("{move_count} 步 · 视频时长 {duration_sec:.1}s · 共 {total_frames} 帧 ({fps}fps)")
    };
    ctx.summary_meta_lbl.set_text(&summary);
}

fn compute_total_frames(total_duration_ms: u64, fps: u32) -> usize {
    let raw = ((total_duration_ms as f64 / 1000.0) * f64::from(fps)).ceil();
    (raw as usize).max(1)
}

fn sanitize_filename_stem(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let collapsed = cleaned.trim_matches('-');
    if collapsed.is_empty() {
        "sumo-solve".to_string()
    } else {
        collapsed.chars().take(48).collect()
    }
}

fn prompt_output_file_and_start(ctx: &Rc<ExportDialogCtx>, parent: &adw::ApplicationWindow) {
    if ctx.active_export.borrow().is_some() {
        return;
    }
    refresh_ffmpeg_status(ctx);
    if !ctx.ffmpeg_ready.get() {
        show_toast(
            &ctx.dialog_toast_weak,
            tr(
                ctx.locale,
                "请先安装 ffmpeg（sudo apt install ffmpeg）",
                "Please install ffmpeg first (sudo apt install ffmpeg)",
            ),
        );
        return;
    }

    let locale = ctx.locale;
    let format = ctx.format.get();
    let aspect = ctx.aspect.get();
    let (ext, filter_name, pattern, mime) = match format {
        VideoOutputFormat::Mp4 => (
            "mp4",
            tr(locale, "MP4 视频 (*.mp4)", "MP4 Video (*.mp4)"),
            "*.mp4",
            "video/mp4",
        ),
        VideoOutputFormat::Webm => (
            "webm",
            tr(locale, "WebM 视频 (*.webm)", "WebM Video (*.webm)"),
            "*.webm",
            "video/webm",
        ),
    };
    let aspect_tag = match aspect {
        VideoAspectMode::Landscape => "16x9",
        VideoAspectMode::Portrait => "9x16",
    };
    let stem = sanitize_filename_stem(&ctx.job.title);
    let suggested_name = format!("{stem}-{aspect_tag}.{ext}");

    let filter = gtk4::FileFilter::new();
    filter.set_name(Some(filter_name));
    filter.add_pattern(pattern);
    filter.add_mime_type(mime);
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);

    let file_dialog = gtk4::FileDialog::builder()
        .title(tr(locale, "保存导出的视频文件", "Save Exported Video"))
        .modal(true)
        .initial_name(suggested_name)
        .filters(&filters)
        .build();

    let ctx_w = Rc::downgrade(ctx);
    file_dialog.save(Some(parent), gio::Cancellable::NONE, move |res| {
        let Ok(file) = res else {
            return;
        };
        let Some(c) = ctx_w.upgrade() else {
            return;
        };
        let Some(mut path) = file.path() else {
            show_toast(
                &c.dialog_toast_weak,
                tr(
                    c.locale,
                    "请选择本地文件系统中的保存路径",
                    "Please choose a local filesystem destination path",
                ),
            );
            return;
        };
        if path.extension().is_none() {
            path.set_extension(ext);
        }
        start_export_pipeline(&c, path);
    });
}

fn build_states_by_step(job: &VideoExportJob, moves: &[String]) -> Vec<CubeState> {
    let mut cur = CubeState::solved(CubeMode::Cube3x3);
    if !job.scramble.trim().is_empty() {
        if let Ok(tokens) = expand_moves_for_mode(&job.scramble, CubeMode::Cube3x3) {
            for tok in tokens {
                let _ = cur.apply_move(&tok);
            }
        }
    }
    if let Some(insp) = job.inspection.as_deref() {
        if !insp.trim().is_empty() {
            if let Ok(tokens) = expand_moves_for_mode(insp, CubeMode::Cube3x3) {
                for tok in tokens {
                    let _ = cur.apply_move(&tok);
                }
            }
        }
    }

    let mut states = Vec::with_capacity(moves.len() + 1);
    states.push(cur.clone());
    for mv in moves {
        let _ = cur.apply_move(mv);
        states.push(cur.clone());
    }
    states
}

fn start_export_pipeline(ctx: &Rc<ExportDialogCtx>, output_path: PathBuf) {
    if ctx.active_export.borrow().is_some() {
        return;
    }

    let aspect = ctx.aspect.get();
    let theme = ctx.theme.get();
    let speed = ctx.speed.get();
    let fps = ctx.fps.get();
    let format = ctx.format.get();

    let layout = compute_video_canvas_layout(aspect);
    let timeline = build_solve_timeline(&ctx.job.solution, ctx.job.solve_duration_ms, speed);
    let total_frames = compute_total_frames(timeline.total_duration_ms, fps);
    let states_by_step = build_states_by_step(&ctx.job, &timeline.moves);
    let stage_rect = stage_cube_rect(&layout, aspect);
    let clear_rgba = HudColors::gl_clear_rgba(theme);

    let mut scene = MaglevSceneState::new(CubeMode::Cube3x3);
    scene.set_palette(ctx.job.palette.clone());
    scene.set_stage_mask(CubeStageMask::Full);
    scene.set_view_mode(MaglevViewMode::Solid);

    let pipe_res = {
        let _rt_guard = shared_runtime().enter();
        FfmpegVideoPipe::spawn(
            layout.width,
            layout.height,
            fps,
            format,
            output_path.clone(),
            PIPE_QUEUE_CAPACITY,
        )
    };

    let pipe = match pipe_res {
        Ok(p) => p,
        Err(err) => {
            refresh_ffmpeg_status(ctx);
            show_toast(&ctx.dialog_toast_weak, &err.to_string());
            return;
        }
    };

    let frame_tx = pipe.frame_sender();

    ctx.settings_card.set_sensitive(false);
    ctx.start_btn.set_sensitive(false);
    ctx.cancel_export_btn.set_visible(true);
    ctx.cancel_export_btn.set_sensitive(true);
    ctx.progress_card.set_visible(true);
    ctx.progress_bar.set_fraction(0.0);
    ctx.progress_status_lbl.set_text(tr(
        ctx.locale,
        "正在初始化离线 HUD 视频渲染管线...",
        "Initializing offline HUD video render pipeline...",
    ));

    let export_gen = ctx.next_export_gen.get().wrapping_add(1);
    ctx.next_export_gen.set(export_gen);

    *ctx.active_export.borrow_mut() = Some(ActiveExportState {
        pipe: Some(pipe),
        frame_tx,
        idle_source: None,
        export_gen,
        frame_idx: 0,
        total_frames,
        fps,
        aspect,
        theme,
        speed,
        layout,
        stage_rect,
        clear_rgba,
        timeline,
        states_by_step,
        scene,
        output_path,
        cancelled: false,
    });

    arm_pump_idle(ctx, export_gen);
}

/// Outcome of one idle render/enqueue step in [`arm_pump_idle`].
pub enum PumpStep {
    Continue,
    WaitBackpressure {
        frame: Vec<u8>,
        frame_tx: async_channel::Sender<Vec<u8>>,
    },
    Done,
}

/// Abstraction over a GLib idle + async channel backpressure pump shared by the export
/// dialog and headless `glib::MainContext` tests.
pub trait BackpressureExportTarget: 'static {
    fn can_arm_idle(self: &Rc<Self>, export_gen: u64) -> bool;
    fn set_idle_source(self: &Rc<Self>, source: Option<glib::SourceId>, export_gen: u64);
    fn step_pump(self: &Rc<Self>, export_gen: u64) -> PumpStep;
    fn finish_backpressure(self: &Rc<Self>, send_ok: bool, export_gen: u64);
}

/// Schedules `glib::idle_add_local` for `target`, pausing when the bounded frame channel is
/// full via `glib::spawn_future_local` awaiting `frame_tx.send(frame).await`, and re-arming
/// once accepted (unless cancelled or superseded).
pub fn arm_pump_idle<T: BackpressureExportTarget>(target: &Rc<T>, export_gen: u64) {
    if !target.can_arm_idle(export_gen) {
        return;
    }

    let target_w = Rc::downgrade(target);
    let source_id = glib::idle_add_local(move || {
        let Some(t) = target_w.upgrade() else {
            return glib::ControlFlow::Break;
        };
        match t.step_pump(export_gen) {
            PumpStep::Continue => glib::ControlFlow::Continue,
            PumpStep::WaitBackpressure { frame, frame_tx } => {
                let resume_w = Rc::downgrade(&t);
                glib::spawn_future_local(async move {
                    let send_ok = frame_tx.send(frame).await.is_ok();
                    if let Some(resumed) = resume_w.upgrade() {
                        resumed.finish_backpressure(send_ok, export_gen);
                    }
                });
                glib::ControlFlow::Break
            }
            PumpStep::Done => glib::ControlFlow::Break,
        }
    });

    target.set_idle_source(Some(source_id), export_gen);
}

enum StepAction {
    Continue {
        progress: (usize, usize),
    },
    WaitBackpressure {
        frame: Vec<u8>,
        frame_tx: async_channel::Sender<Vec<u8>>,
        progress: (usize, usize),
    },
    Finalize(FfmpegVideoPipe, PathBuf),
    Error(String),
    Reset,
}

enum ResumeAction {
    Ignore,
    ArmIdle,
    Finalize(FfmpegVideoPipe, PathBuf),
    Reset,
}

fn update_export_progress_ui(ctx: &ExportDialogCtx, done: usize, total: usize) {
    let frac = (done as f64 / total.max(1) as f64).clamp(0.0, 1.0);
    let pct = (frac * 100.0).round() as u32;
    ctx.progress_bar.set_fraction(frac);
    let status_msg = if ctx.locale == AppLocale::EnUs {
        format!("Rendering HUD frame {done} / {total} ({pct}%)")
    } else {
        format!("正在渲染第 {done} / {total} 帧 ({pct}%)")
    };
    ctx.progress_status_lbl.set_text(&status_msg);
}

impl BackpressureExportTarget for ExportDialogCtx {
    fn can_arm_idle(self: &Rc<Self>, export_gen: u64) -> bool {
        let guard = self.active_export.borrow();
        guard.as_ref().is_some_and(|active| {
            !active.cancelled && active.export_gen == export_gen && active.idle_source.is_none()
        })
    }

    fn set_idle_source(self: &Rc<Self>, source: Option<glib::SourceId>, export_gen: u64) {
        let mut guard = self.active_export.borrow_mut();
        if let Some(active) = guard.as_mut() {
            if !active.cancelled && active.export_gen == export_gen {
                active.idle_source = source;
                return;
            }
        }
        if let Some(src) = source {
            src.remove();
        }
    }

    fn step_pump(self: &Rc<Self>, export_gen: u64) -> PumpStep {
        let action = {
            let mut guard = self.active_export.borrow_mut();
            let Some(active) = guard.as_mut() else {
                return PumpStep::Done;
            };
            if active.cancelled || active.export_gen != export_gen {
                active.idle_source = None;
                return PumpStep::Done;
            }

            if active.frame_idx >= active.total_frames {
                active.idle_source = None;
                if let Some(pipe) = active.pipe.take() {
                    StepAction::Finalize(pipe, active.output_path.clone())
                } else {
                    StepAction::Reset
                }
            } else {
                // Render the next frame offscreen (3D FBO -> Cairo+Pango HUD -> RGBA8)
                let elapsed_ms =
                    if active.total_frames <= 1 || active.frame_idx + 1 >= active.total_frames {
                        active.timeline.total_duration_ms as f64
                    } else {
                        ((active.frame_idx as f64) * 1000.0 / f64::from(active.fps))
                            .min(active.timeline.total_duration_ms as f64)
                    };

                let sample = sample_timeline_frame(&active.timeline, elapsed_ms);
                let fallback_state = active
                    .states_by_step
                    .last()
                    .cloned()
                    .unwrap_or_else(|| CubeState::solved(CubeMode::Cube3x3));
                let base_state = active
                    .states_by_step
                    .get(sample.completed_moves)
                    .unwrap_or(&fallback_state);
                active.scene.set_export_frame_pose(
                    base_state,
                    sample.active_move_token.as_deref(),
                    sample.active_move_progress,
                );

                let stage_rgba = self
                    .cube3d
                    .render_scene_offscreen_rgba(
                        &active.scene,
                        active.stage_rect.width,
                        active.stage_rect.height,
                        active.clear_rgba,
                    )
                    .ok();
                let stage_slice = stage_rgba
                    .as_deref()
                    .map(|bytes| (bytes, active.stage_rect.width, active.stage_rect.height));

                let hud_res = render_hud_frame_rgba(
                    &self.job,
                    &sample,
                    &active.timeline.moves,
                    &active.layout,
                    active.aspect,
                    active.theme,
                    active.speed,
                    self.locale,
                    stage_slice,
                );

                match hud_res {
                    Ok(frame_bytes) => {
                        active.frame_idx += 1;
                        let progress = (active.frame_idx, active.total_frames);

                        match active.frame_tx.try_send(frame_bytes) {
                            Ok(()) => StepAction::Continue { progress },
                            Err(async_channel::TrySendError::Full(returned)) => {
                                active.idle_source = None;
                                StepAction::WaitBackpressure {
                                    frame: returned,
                                    frame_tx: active.frame_tx.clone(),
                                    progress,
                                }
                            }
                            Err(async_channel::TrySendError::Closed(_)) => {
                                active.idle_source = None;
                                if let Some(pipe) = active.pipe.take() {
                                    StepAction::Finalize(pipe, active.output_path.clone())
                                } else {
                                    StepAction::Reset
                                }
                            }
                        }
                    }
                    Err(err) => {
                        active.idle_source = None;
                        active.cancelled = true;
                        active.frame_tx.close();
                        if let Some(pipe) = active.pipe.take() {
                            shared_runtime().spawn(async move {
                                pipe.cancel().await;
                            });
                        }
                        StepAction::Error(err)
                    }
                }
            }
        };

        match action {
            StepAction::Continue {
                progress: (done, total),
            } => {
                update_export_progress_ui(self, done, total);
                PumpStep::Continue
            }
            StepAction::WaitBackpressure {
                frame,
                frame_tx,
                progress: (done, total),
            } => {
                update_export_progress_ui(self, done, total);
                PumpStep::WaitBackpressure { frame, frame_tx }
            }
            StepAction::Finalize(pipe, output_path) => {
                finalize_export_pipe(self, pipe, output_path);
                PumpStep::Done
            }
            StepAction::Error(err) => {
                show_toast(&self.dialog_toast_weak, &err);
                reset_ui_after_export(self, Some(err));
                PumpStep::Done
            }
            StepAction::Reset => {
                reset_ui_after_export(self, None);
                PumpStep::Done
            }
        }
    }

    fn finish_backpressure(self: &Rc<Self>, send_ok: bool, export_gen: u64) {
        let resume = {
            let mut guard = self.active_export.borrow_mut();
            let Some(active) = guard.as_mut() else {
                return;
            };
            if active.cancelled || active.export_gen != export_gen {
                ResumeAction::Ignore
            } else if send_ok && active.frame_idx < active.total_frames {
                ResumeAction::ArmIdle
            } else if let Some(pipe) = active.pipe.take() {
                ResumeAction::Finalize(pipe, active.output_path.clone())
            } else {
                ResumeAction::Reset
            }
        };

        match resume {
            ResumeAction::Ignore => {}
            ResumeAction::ArmIdle => arm_pump_idle(self, export_gen),
            ResumeAction::Finalize(pipe, output_path) => {
                finalize_export_pipe(self, pipe, output_path);
            }
            ResumeAction::Reset => reset_ui_after_export(self, None),
        }
    }
}

fn finalize_export_pipe(ctx: &Rc<ExportDialogCtx>, pipe: FfmpegVideoPipe, _output_path: PathBuf) {
    ctx.cancel_export_btn.set_sensitive(false);
    ctx.progress_bar.set_fraction(1.0);
    ctx.progress_status_lbl.set_text(tr(
        ctx.locale,
        "所有帧已送入编码器，正在封装视频文件...",
        "Finalizing video container...",
    ));

    let (tx, rx) = async_channel::bounded::<Result<PathBuf, VideoExportError>>(1);
    shared_runtime().spawn(async move {
        let res = pipe.finish().await;
        let _ = tx.send(res).await;
    });

    let ctx_w = Rc::downgrade(ctx);
    let parent_toast = ctx.parent_toast_weak.clone();
    let locale = ctx.locale;
    glib::spawn_future_local(async move {
        let Ok(res) = rx.recv().await else {
            return;
        };

        match res {
            Ok(saved_path) => {
                let msg = if locale == AppLocale::EnUs {
                    format!("Video exported: {}", saved_path.display())
                } else {
                    format!("视频已成功导出：{}", saved_path.display())
                };
                show_toast(&parent_toast, &msg);
                if let Some(c) = ctx_w.upgrade() {
                    reset_ui_after_export(&c, Some(msg));
                }
            }
            Err(err) => {
                let msg = err.to_string();
                show_toast(&parent_toast, &msg);
                if let Some(c) = ctx_w.upgrade() {
                    show_toast(&c.dialog_toast_weak, &msg);
                    reset_ui_after_export(&c, Some(msg));
                }
            }
        }
    });
}

fn cancel_active_export(ctx: &Rc<ExportDialogCtx>, show_ui_feedback: bool) {
    ctx.next_export_gen
        .set(ctx.next_export_gen.get().wrapping_add(1));
    let pipe_opt = {
        let mut guard = ctx.active_export.borrow_mut();
        let Some(mut active) = guard.take() else {
            return;
        };
        active.cancelled = true;
        active.frame_tx.close();
        if let Some(src) = active.idle_source.take() {
            src.remove();
        }
        active.pipe.take()
    };

    if show_ui_feedback {
        ctx.cancel_export_btn.set_sensitive(false);
        ctx.progress_status_lbl.set_text(tr(
            ctx.locale,
            "正在取消导出并清理半成品...",
            "Cancelling export and cleaning partial output...",
        ));
    }

    if let Some(pipe) = pipe_opt {
        let (tx, rx) = async_channel::bounded::<()>(1);
        shared_runtime().spawn(async move {
            pipe.cancel().await;
            let _ = tx.send(()).await;
        });

        let ctx_w = Rc::downgrade(ctx);
        let parent_toast = ctx.parent_toast_weak.clone();
        let locale = ctx.locale;
        glib::spawn_future_local(async move {
            let _ = rx.recv().await;
            let msg = tr(locale, "视频导出已取消", "Video export cancelled");
            show_toast(&parent_toast, msg);
            if show_ui_feedback {
                if let Some(c) = ctx_w.upgrade() {
                    reset_ui_after_export(&c, Some(msg.to_string()));
                }
            }
        });
    } else if show_ui_feedback {
        reset_ui_after_export(
            ctx,
            Some(tr(ctx.locale, "视频导出已取消", "Video export cancelled").to_string()),
        );
    }
}

fn reset_ui_after_export(ctx: &Rc<ExportDialogCtx>, status_override: Option<String>) {
    ctx.next_export_gen
        .set(ctx.next_export_gen.get().wrapping_add(1));
    if let Some(mut active) = ctx.active_export.borrow_mut().take() {
        active.cancelled = true;
        active.frame_tx.close();
        if let Some(src) = active.idle_source.take() {
            src.remove();
        }
    }
    ctx.settings_card.set_sensitive(true);
    ctx.cancel_export_btn.set_visible(false);
    ctx.cancel_export_btn.set_sensitive(false);
    refresh_ffmpeg_status(ctx);
    if let Some(status) = status_override {
        ctx.progress_card.set_visible(true);
        ctx.progress_status_lbl.set_text(&status);
    }
}
