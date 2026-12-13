//! Offline solve video timeline math, canvas layout, and bounded `ffmpeg` stdin pipe.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use sumo_core::cube::transforms::expand_moves_for_mode;
use sumo_core::CubeMode;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;

const LEAD_IN_MS: u64 = 800;
const HOLD_END_MS: u64 = 1400;
const MAX_STDERR_BYTES: usize = 16 * 1024;

/// Aspect ratio presets for offline solve video exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum VideoAspectMode {
    #[default]
    Landscape,
    Portrait,
}

/// Visual theme for the exported HUD video frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum VideoThemeMode {
    #[default]
    Dark,
    Light,
}

/// Supported container/codec presets encoded via external `ffmpeg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum VideoOutputFormat {
    #[default]
    Mp4,
    Webm,
}

/// Pixel-space rectangle within an exported video canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoLayoutRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Complete three-region HUD layout matching the legacy `solveVideoExporter` geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoCanvasLayout {
    pub width: i32,
    pub height: i32,
    pub header_box: VideoLayoutRect,
    pub stage_box: VideoLayoutRect,
    pub caption_box: VideoLayoutRect,
}

/// Single move interval in the exported solve timeline (wall-clock playback milliseconds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineSegment {
    pub index: usize,
    pub r#move: String,
    pub start_ms: f64,
    pub end_ms: f64,
}

/// Full playback timeline including lead-in, scaled solve segments, and final hold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolveVideoTimeline {
    pub moves: Vec<String>,
    pub segments: Vec<TimelineSegment>,
    pub lead_in_ms: u64,
    pub hold_end_ms: u64,
    pub solve_duration_ms: u64,
    pub total_duration_ms: u64,
}

/// Evaluated timeline state at a single frame timestamp.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineSample {
    pub completed_moves: usize,
    pub active_move_index: Option<usize>,
    pub active_move_token: Option<String>,
    pub active_move_progress: f32,
    pub display_elapsed_ms: u64,
    pub progress_percent: u8,
}

/// Errors returned during `ffmpeg` discovery, spawning, frame streaming, or encoding.
#[derive(Debug, Error)]
pub enum VideoExportError {
    #[error("未检测到 ffmpeg，无法导出视频。请先在终端安装：sudo apt install ffmpeg")]
    FfmpegNotFound,
    #[error("无效的视频导出参数：{0}")]
    InvalidConfig(String),
    #[error("启动 ffmpeg 进程失败：{0}")]
    SpawnFailed(#[source] std::io::Error),
    #[error("向 ffmpeg 写入视频帧失败：{0}")]
    WriteFailed(String),
    #[error("ffmpeg 编码失败（退出码 {code:?}）：{stderr}")]
    EncodingFailed { code: Option<i32>, stderr: String },
    #[error("视频导出已取消")]
    Cancelled,
}

/// Computes the 16:9 (`1280×720`) or 9:16 (`720×1280`) non-overlapping HUD canvas layout.
pub fn compute_video_canvas_layout(aspect: VideoAspectMode) -> VideoCanvasLayout {
    match aspect {
        VideoAspectMode::Portrait => {
            let (width, height) = (720, 1280);
            let pad = 28;
            let header_h = 92;
            let caption_h = 380;
            let stage_y = pad + header_h + 14;
            let stage_h = height - stage_y - caption_h - pad - 16;
            VideoCanvasLayout {
                width,
                height,
                header_box: VideoLayoutRect {
                    x: pad,
                    y: pad,
                    width: width - pad * 2,
                    height: header_h,
                },
                stage_box: VideoLayoutRect {
                    x: pad,
                    y: stage_y,
                    width: width - pad * 2,
                    height: stage_h,
                },
                caption_box: VideoLayoutRect {
                    x: pad,
                    y: stage_y + stage_h + 16,
                    width: width - pad * 2,
                    height: caption_h,
                },
            }
        }
        VideoAspectMode::Landscape => {
            let (width, height) = (1280, 720);
            let pad = 28;
            let header_h = 72;
            let caption_h = 178;
            let stage_y = pad + header_h + 12;
            let stage_h = height - stage_y - caption_h - pad - 12;
            VideoCanvasLayout {
                width,
                height,
                header_box: VideoLayoutRect {
                    x: pad,
                    y: pad,
                    width: width - pad * 2,
                    height: header_h,
                },
                stage_box: VideoLayoutRect {
                    x: pad,
                    y: stage_y,
                    width: width - pad * 2,
                    height: stage_h,
                },
                caption_box: VideoLayoutRect {
                    x: pad,
                    y: stage_y + stage_h + 12,
                    width: width - pad * 2,
                    height: caption_h,
                },
            }
        }
    }
}

/// Expands solution moves and constructs a timed playback schedule with lead-in and hold-end.
pub fn build_solve_timeline(
    solution_text: &str,
    solve_duration_ms: u64,
    playback_speed: f64,
) -> SolveVideoTimeline {
    let moves = expand_moves_for_mode(solution_text, CubeMode::Cube3x3)
        .or_else(|_| expand_moves_for_mode(solution_text, CubeMode::Cube4x4))
        .unwrap_or_else(|_| {
            solution_text
                .split_whitespace()
                .filter(|tok| !tok.is_empty())
                .map(str::to_string)
                .collect()
        });

    let safe_speed = if playback_speed.is_finite() && playback_speed > 0.0 {
        playback_speed.clamp(0.2, 2.0)
    } else {
        1.0
    };

    let move_count = moves.len() as u64;
    let raw_solve_ms = if solve_duration_ms == 0 {
        move_count.saturating_mul(240)
    } else {
        solve_duration_ms
    };
    let base_solve_ms = raw_solve_ms.max(move_count.saturating_mul(90));
    let scaled_solve_ms = ((base_solve_ms as f64) / safe_speed).round().max(0.0) as u64;

    let mut segments = Vec::with_capacity(moves.len());
    if !moves.is_empty() {
        let per_move = (scaled_solve_ms as f64) / (moves.len() as f64);
        for (index, mv) in moves.iter().enumerate() {
            let start_ms = (LEAD_IN_MS as f64) + (index as f64) * per_move;
            segments.push(TimelineSegment {
                index,
                r#move: mv.clone(),
                start_ms,
                end_ms: start_ms + per_move,
            });
        }
    }

    SolveVideoTimeline {
        moves,
        segments,
        lead_in_ms: LEAD_IN_MS,
        hold_end_ms: HOLD_END_MS,
        solve_duration_ms: base_solve_ms,
        total_duration_ms: LEAD_IN_MS
            .saturating_add(scaled_solve_ms)
            .saturating_add(HOLD_END_MS),
    }
}

/// Samples completed moves, active move progress `[0.0, 1.0]`, and displayed solve timer at `elapsed_ms`.
pub fn sample_timeline_frame(timeline: &SolveVideoTimeline, elapsed_ms: f64) -> TimelineSample {
    let elapsed = if elapsed_ms.is_finite() {
        elapsed_ms.max(0.0)
    } else {
        0.0
    };

    let progress_percent = if timeline.total_duration_ms == 0 {
        100
    } else {
        ((elapsed / (timeline.total_duration_ms as f64)) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    };

    let lead_in = timeline.lead_in_ms as f64;
    if elapsed < lead_in {
        return TimelineSample {
            completed_moves: 0,
            active_move_index: None,
            active_move_token: None,
            active_move_progress: 0.0,
            display_elapsed_ms: 0,
            progress_percent,
        };
    }

    let solve_wall_elapsed = elapsed - lead_in;
    let scaled_total_solve = timeline
        .total_duration_ms
        .saturating_sub(timeline.lead_in_ms.saturating_add(timeline.hold_end_ms))
        as f64;
    let ratio = if scaled_total_solve > 0.0 {
        (solve_wall_elapsed / scaled_total_solve).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let mut display_elapsed_ms = (ratio * (timeline.solve_duration_ms as f64))
        .round()
        .max(0.0) as u64;

    let mut completed_moves = 0usize;
    let mut active_move_index = None;
    let mut active_move_token = None;
    let mut active_move_progress = 0.0f32;
    let mut found_active = false;

    for seg in &timeline.segments {
        if elapsed >= seg.end_ms {
            completed_moves = seg.index + 1;
        } else if elapsed >= seg.start_ms {
            completed_moves = seg.index;
            active_move_index = Some(seg.index);
            active_move_token = Some(seg.r#move.clone());
            let span = (seg.end_ms - seg.start_ms).max(1.0);
            active_move_progress = ((elapsed - seg.start_ms) / span).clamp(0.0, 1.0) as f32;
            found_active = true;
            break;
        }
    }

    if !found_active && elapsed >= lead_in + scaled_total_solve {
        completed_moves = timeline.moves.len();
        display_elapsed_ms = timeline.solve_duration_ms;
    }

    TimelineSample {
        completed_moves,
        active_move_index,
        active_move_token,
        active_move_progress,
        display_elapsed_ms,
        progress_percent,
    }
}

/// Locates an executable `ffmpeg` binary in `PATH`, returning [`VideoExportError::FfmpegNotFound`] if absent.
pub fn detect_ffmpeg_binary() -> Result<PathBuf, VideoExportError> {
    crate::find_executable_in_path("ffmpeg").ok_or(VideoExportError::FfmpegNotFound)
}

/// Builds the exact `ffmpeg` CLI arguments for raw RGBA8 stdin streaming.
pub fn build_ffmpeg_args(
    width: i32,
    height: i32,
    fps: u32,
    format: VideoOutputFormat,
    output_path: &Path,
) -> Vec<String> {
    let mut args = vec![
        "-y".to_string(),
        "-f".to_string(),
        "rawvideo".to_string(),
        "-pix_fmt".to_string(),
        "rgba".to_string(),
        "-s".to_string(),
        format!("{width}x{height}"),
        "-r".to_string(),
        fps.to_string(),
        "-i".to_string(),
        "pipe:0".to_string(),
    ];

    match format {
        VideoOutputFormat::Mp4 => {
            args.extend([
                "-c:v".to_string(),
                "libx264".to_string(),
                "-pix_fmt".to_string(),
                "yuv420p".to_string(),
                "-movflags".to_string(),
                "+faststart".to_string(),
            ]);
        }
        VideoOutputFormat::Webm => {
            args.extend([
                "-c:v".to_string(),
                "libvpx-vp9".to_string(),
                "-b:v".to_string(),
                "0".to_string(),
                "-crf".to_string(),
                "30".to_string(),
                "-pix_fmt".to_string(),
                "yuv420p".to_string(),
            ]);
        }
    }

    args.push(output_path.to_string_lossy().into_owned());
    args
}

fn resolve_ffmpeg_binary(ffmpeg_bin: &Path) -> Result<PathBuf, VideoExportError> {
    if ffmpeg_bin.as_os_str().is_empty() {
        return Err(VideoExportError::FfmpegNotFound);
    }

    if crate::is_executable_file(ffmpeg_bin) {
        return Ok(ffmpeg_bin.to_path_buf());
    }

    if ffmpeg_bin.components().count() == 1 {
        if let Some(found) = crate::find_executable_in_path(&ffmpeg_bin.to_string_lossy()) {
            return Ok(found);
        }
    }

    Err(VideoExportError::FfmpegNotFound)
}

async fn read_bounded_stderr(stderr: Option<ChildStderr>) -> String {
    let Some(mut stderr) = stderr else {
        return String::new();
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_STDERR_BYTES * 2 {
                    let excess = buf.len() - MAX_STDERR_BYTES;
                    buf.drain(..excess);
                }
            }
        }
    }
    if buf.len() > MAX_STDERR_BYTES {
        let excess = buf.len() - MAX_STDERR_BYTES;
        buf.drain(..excess);
    }
    String::from_utf8_lossy(&buf).trim().to_string()
}

async fn abort_and_cleanup(
    mut child: Child,
    stdin: Option<ChildStdin>,
    stderr_task: JoinHandle<String>,
    output_path: &Path,
) -> Result<PathBuf, VideoExportError> {
    drop(stdin);
    let _ = child.kill().await;
    let _ = child.wait().await;
    stderr_task.abort();
    let _ = tokio::fs::remove_file(output_path).await;
    Err(VideoExportError::Cancelled)
}

async fn handle_stdin_write_failure(
    mut child: Child,
    stdin: ChildStdin,
    stderr_task: JoinHandle<String>,
    output_path: &Path,
    err: std::io::Error,
) -> VideoExportError {
    drop(stdin);
    let status = child.wait().await;
    let stderr = stderr_task.await.unwrap_or_default();
    let _ = tokio::fs::remove_file(output_path).await;
    if let Ok(status) = status {
        if !status.success() {
            return VideoExportError::EncodingFailed {
                code: status.code(),
                stderr,
            };
        }
    }
    VideoExportError::WriteFailed(err.to_string())
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    loop {
        if *cancel_rx.borrow_and_update() {
            return;
        }
        if cancel_rx.changed().await.is_err() {
            return;
        }
    }
}

async fn run_ffmpeg_pipe_loop(
    mut child: Child,
    mut stdin: ChildStdin,
    stderr_task: JoinHandle<String>,
    rx: async_channel::Receiver<Vec<u8>>,
    mut cancel_rx: watch::Receiver<bool>,
    output_path: PathBuf,
    expected_frame_bytes: usize,
) -> Result<PathBuf, VideoExportError> {
    loop {
        if *cancel_rx.borrow_and_update() {
            return abort_and_cleanup(child, Some(stdin), stderr_task, &output_path).await;
        }

        let next_frame = tokio::select! {
            biased;
            () = wait_for_cancel(&mut cancel_rx) => {
                return abort_and_cleanup(child, Some(stdin), stderr_task, &output_path).await;
            }
            recv = rx.recv() => recv,
        };

        let frame = match next_frame {
            Ok(frame) => frame,
            Err(_) => break,
        };

        if frame.len() != expected_frame_bytes {
            let _ = abort_and_cleanup(child, Some(stdin), stderr_task, &output_path).await;
            return Err(VideoExportError::WriteFailed(format!(
                "帧字节数不匹配：期望 {expected_frame_bytes} 字节，实际 {} 字节",
                frame.len()
            )));
        }

        let write_res = tokio::select! {
            biased;
            () = wait_for_cancel(&mut cancel_rx) => {
                return abort_and_cleanup(child, Some(stdin), stderr_task, &output_path).await;
            }
            res = stdin.write_all(&frame) => res,
        };

        if let Err(err) = write_res {
            return Err(
                handle_stdin_write_failure(child, stdin, stderr_task, &output_path, err).await,
            );
        }
    }

    if *cancel_rx.borrow_and_update() {
        return abort_and_cleanup(child, Some(stdin), stderr_task, &output_path).await;
    }

    let flush_res = tokio::select! {
        biased;
        () = wait_for_cancel(&mut cancel_rx) => {
            return abort_and_cleanup(child, Some(stdin), stderr_task, &output_path).await;
        }
        res = stdin.flush() => res,
    };

    if let Err(err) = flush_res {
        return Err(handle_stdin_write_failure(child, stdin, stderr_task, &output_path, err).await);
    }
    drop(stdin);

    let status_res = tokio::select! {
        biased;
        () = wait_for_cancel(&mut cancel_rx) => {
            return abort_and_cleanup(child, None, stderr_task, &output_path).await;
        }
        res = child.wait() => res,
    };

    let status = match status_res {
        Ok(status) => status,
        Err(err) => {
            stderr_task.abort();
            let _ = tokio::fs::remove_file(&output_path).await;
            return Err(VideoExportError::SpawnFailed(err));
        }
    };

    let stderr = stderr_task.await.unwrap_or_default();
    if *cancel_rx.borrow_and_update() {
        let _ = tokio::fs::remove_file(&output_path).await;
        return Err(VideoExportError::Cancelled);
    }

    if status.success() {
        Ok(output_path)
    } else {
        let _ = tokio::fs::remove_file(&output_path).await;
        Err(VideoExportError::EncodingFailed {
            code: status.code(),
            stderr,
        })
    }
}

/// Bounded-channel background pipe feeding raw RGBA frames into an external `ffmpeg` process.
pub struct FfmpegVideoPipe {
    tx: async_channel::Sender<Vec<u8>>,
    cancel_tx: watch::Sender<bool>,
    task: Option<JoinHandle<Result<PathBuf, VideoExportError>>>,
    completed: bool,
}

impl FfmpegVideoPipe {
    /// Spawns `ffmpeg` resolved from `PATH` with a bounded frame queue of `capacity` frames.
    pub fn spawn(
        width: i32,
        height: i32,
        fps: u32,
        format: VideoOutputFormat,
        output_path: PathBuf,
        capacity: usize,
    ) -> Result<Self, VideoExportError> {
        let ffmpeg_bin = detect_ffmpeg_binary()?;
        Self::spawn_with_binary(
            &ffmpeg_bin,
            width,
            height,
            fps,
            format,
            output_path,
            capacity,
        )
    }

    /// Spawns an explicit `ffmpeg` binary (or test mock) with a bounded RGBA frame channel.
    pub fn spawn_with_binary(
        ffmpeg_bin: &Path,
        width: i32,
        height: i32,
        fps: u32,
        format: VideoOutputFormat,
        output_path: PathBuf,
        capacity: usize,
    ) -> Result<Self, VideoExportError> {
        if width <= 0 || height <= 0 {
            return Err(VideoExportError::InvalidConfig(format!(
                "视频分辨率必须大于 0（当前为 {width}x{height}）"
            )));
        }
        if fps == 0 {
            return Err(VideoExportError::InvalidConfig(
                "视频帧率 fps 必须大于 0".to_string(),
            ));
        }
        if capacity == 0 {
            return Err(VideoExportError::InvalidConfig(
                "帧缓冲队列容量 capacity 必须大于 0".to_string(),
            ));
        }
        if output_path.as_os_str().is_empty() {
            return Err(VideoExportError::InvalidConfig(
                "输出文件路径不能为空".to_string(),
            ));
        }

        let expected_frame_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| {
                VideoExportError::InvalidConfig(format!("视频帧尺寸溢出：{width}x{height}"))
            })?;

        let resolved_bin = resolve_ffmpeg_binary(ffmpeg_bin)?;
        let args = build_ffmpeg_args(width, height, fps, format, &output_path);

        let mut cmd = Command::new(&resolved_bin);
        cmd.args(&args[..args.len().saturating_sub(1)])
            .arg(&output_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(VideoExportError::SpawnFailed)?;
        let stdin = child.stdin.take().ok_or_else(|| {
            VideoExportError::SpawnFailed(std::io::Error::other("无法打开 ffmpeg 标准输入管道"))
        })?;
        let stderr_task = tokio::spawn(read_bounded_stderr(child.stderr.take()));

        let (tx, rx) = async_channel::bounded(capacity);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let task = tokio::spawn(run_ffmpeg_pipe_loop(
            child,
            stdin,
            stderr_task,
            rx,
            cancel_rx,
            output_path,
            expected_frame_bytes,
        ));

        Ok(Self {
            tx,
            cancel_tx,
            task: Some(task),
            completed: false,
        })
    }

    /// Returns a sender handle for pushing `width * height * 4` RGBA frames into the bounded queue.
    pub fn frame_sender(&self) -> async_channel::Sender<Vec<u8>> {
        self.tx.clone()
    }

    /// Closes the frame stream, flushes `ffmpeg` stdin, and waits for container finalization.
    pub async fn finish(mut self) -> Result<PathBuf, VideoExportError> {
        self.tx.close();
        let result = match self.task.take() {
            Some(handle) => handle.await.map_err(|err| {
                VideoExportError::WriteFailed(format!("ffmpeg 导出任务异常中止：{err}"))
            })?,
            None => Err(VideoExportError::Cancelled),
        };
        self.completed = true;
        result
    }

    /// Immediately cancels encoding, kills and reaps `ffmpeg`, and deletes any partial output file.
    pub async fn cancel(mut self) {
        let _ = self.cancel_tx.send(true);
        self.tx.close();
        if let Some(handle) = self.task.take() {
            let _ = handle.await;
        }
        self.completed = true;
    }
}

impl Drop for FfmpegVideoPipe {
    fn drop(&mut self) {
        if !self.completed {
            let _ = self.cancel_tx.send(true);
            self.tx.close();
        }
    }
}
