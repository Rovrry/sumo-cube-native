use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sumo_services::audio::{detect_audio_player, play_sound_cue, synthesize_wav_pcm16, SoundCue};
use sumo_services::video_exporter::{
    build_ffmpeg_args, build_solve_timeline, compute_video_canvas_layout, sample_timeline_frame,
    FfmpegVideoPipe, VideoAspectMode, VideoExportError, VideoLayoutRect, VideoOutputFormat,
};

fn rect_inside_canvas(rect: VideoLayoutRect, width: i32, height: i32) -> bool {
    rect.width > 0
        && rect.height > 0
        && rect.x >= 0
        && rect.y >= 0
        && rect.x + rect.width <= width
        && rect.y + rect.height <= height
}

fn rects_overlap(a: VideoLayoutRect, b: VideoLayoutRect) -> bool {
    let x_overlap = a.x < b.x + b.width && b.x < a.x + a.width;
    let y_overlap = a.y < b.y + b.height && b.y < a.y + a.height;
    x_overlap && y_overlap
}

#[test]
fn test_video_canvas_layout_landscape_and_portrait() {
    let landscape = compute_video_canvas_layout(VideoAspectMode::Landscape);
    assert_eq!((landscape.width, landscape.height), (1280, 720));
    assert!(rect_inside_canvas(
        landscape.header_box,
        landscape.width,
        landscape.height
    ));
    assert!(rect_inside_canvas(
        landscape.stage_box,
        landscape.width,
        landscape.height
    ));
    assert!(rect_inside_canvas(
        landscape.caption_box,
        landscape.width,
        landscape.height
    ));
    assert!(!rects_overlap(landscape.header_box, landscape.stage_box));
    assert!(!rects_overlap(landscape.stage_box, landscape.caption_box));
    assert!(!rects_overlap(landscape.header_box, landscape.caption_box));

    let portrait = compute_video_canvas_layout(VideoAspectMode::Portrait);
    assert_eq!((portrait.width, portrait.height), (720, 1280));
    assert!(rect_inside_canvas(
        portrait.header_box,
        portrait.width,
        portrait.height
    ));
    assert!(rect_inside_canvas(
        portrait.stage_box,
        portrait.width,
        portrait.height
    ));
    assert!(rect_inside_canvas(
        portrait.caption_box,
        portrait.width,
        portrait.height
    ));
    assert!(!rects_overlap(portrait.header_box, portrait.stage_box));
    assert!(!rects_overlap(portrait.stage_box, portrait.caption_box));
    assert!(!rects_overlap(portrait.header_box, portrait.caption_box));
}

#[test]
fn test_solve_timeline_and_frame_sampling() {
    let normal = build_solve_timeline("(R U R' U')2", 4000, 1.0);
    assert_eq!(normal.lead_in_ms, 800);
    assert_eq!(normal.hold_end_ms, 1400);
    assert_eq!(
        normal.moves,
        vec!["R", "U", "R'", "U'", "R", "U", "R'", "U'"]
    );
    assert_eq!(normal.segments.len(), 8);
    assert_eq!(normal.solve_duration_ms, 4000);
    assert_eq!(normal.total_duration_ms, 800 + 4000 + 1400);

    let slow = build_solve_timeline("(R U R' U')2", 4000, 0.5);
    assert_eq!(slow.lead_in_ms, 800);
    assert_eq!(slow.hold_end_ms, 1400);
    assert_eq!(slow.solve_duration_ms, 4000);
    let normal_solve_span = normal.total_duration_ms - normal.lead_in_ms - normal.hold_end_ms;
    let slow_solve_span = slow.total_duration_ms - slow.lead_in_ms - slow.hold_end_ms;
    assert_eq!(slow_solve_span, normal_solve_span * 2);
    assert_eq!(slow.total_duration_ms, 800 + 8000 + 1400);

    // Lead-in phase: timer stays at 0 and no move is active yet
    let lead_in = sample_timeline_frame(&normal, 400.0);
    assert_eq!(lead_in.completed_moves, 0);
    assert_eq!(lead_in.active_move_index, None);
    assert_eq!(lead_in.active_move_token, None);
    assert_eq!(lead_in.display_elapsed_ms, 0);
    assert!(lead_in.progress_percent < 15);

    // Mid-solve phase: inside segment 2 (1800..2300ms)
    let seg2 = &normal.segments[2];
    let mid_t = (seg2.start_ms + seg2.end_ms) * 0.5;
    let mid = sample_timeline_frame(&normal, mid_t);
    assert_eq!(mid.completed_moves, 2);
    assert_eq!(mid.active_move_index, Some(2));
    assert_eq!(mid.active_move_token.as_deref(), Some("R'"));
    assert!(
        mid.active_move_progress > 0.0 && mid.active_move_progress < 1.0,
        "expected active progress in (0..1), got {}",
        mid.active_move_progress
    );
    assert!(mid.display_elapsed_ms > 0 && mid.display_elapsed_ms < normal.solve_duration_ms);

    // Hold-end phase: all moves completed and timer frozen at solve_duration_ms
    let hold_end = sample_timeline_frame(&normal, (normal.total_duration_ms - 200) as f64);
    assert_eq!(hold_end.completed_moves, normal.moves.len());
    assert_eq!(hold_end.active_move_index, None);
    assert_eq!(hold_end.active_move_token, None);
    assert_eq!(hold_end.display_elapsed_ms, normal.solve_duration_ms);
    assert!(hold_end.progress_percent >= 90);

    // Edge cases: empty solution, 4x4 notation, negative/NaN timestamps, past-end timestamp
    let empty_tl = build_solve_timeline("   ", 0, f64::NAN);
    assert!(empty_tl.moves.is_empty());
    assert_eq!(empty_tl.total_duration_ms, 800 + 1400);
    let neg_sample = sample_timeline_frame(&normal, -50.0);
    assert_eq!(neg_sample.completed_moves, 0);
    assert_eq!(neg_sample.display_elapsed_ms, 0);
    let nan_sample = sample_timeline_frame(&normal, f64::NAN);
    assert_eq!(nan_sample.completed_moves, 0);
    let end_sample = sample_timeline_frame(&normal, (normal.total_duration_ms + 500) as f64);
    assert_eq!(end_sample.progress_percent, 100);
    assert_eq!(end_sample.completed_moves, normal.moves.len());

    let tl_4x4 = build_solve_timeline("Rw U Rw'", 900, 1.0);
    assert_eq!(tl_4x4.moves, vec!["Rw", "U", "Rw'"]);
}

static MOCK_SCRIPT_SPAWN_LOCK: Mutex<()> = Mutex::new(());

fn write_executable_script(path: &Path, body: &str) -> std::io::Result<()> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("mock_script");
    let staging_path = path.with_file_name(format!(".{file_name}.staging"));
    {
        let mut file = fs::File::create(&staging_path)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
    }
    let perms = fs::Permissions::from_mode(0o755);
    fs::set_permissions(&staging_path, perms)?;
    fs::rename(&staging_path, path)
}

#[allow(clippy::too_many_arguments)]
fn spawn_mock_ffmpeg_pipe(
    script_path: &Path,
    script_body: &str,
    width: i32,
    height: i32,
    fps: u32,
    format: VideoOutputFormat,
    output_path: PathBuf,
    capacity: usize,
) -> Result<FfmpegVideoPipe, VideoExportError> {
    let _guard = MOCK_SCRIPT_SPAWN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    write_executable_script(script_path, script_body).map_err(VideoExportError::SpawnFailed)?;

    let mut attempt = 0u8;
    loop {
        match FfmpegVideoPipe::spawn_with_binary(
            script_path,
            width,
            height,
            fps,
            format,
            output_path.clone(),
            capacity,
        ) {
            Ok(pipe) => return Ok(pipe),
            Err(VideoExportError::SpawnFailed(err))
                if err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 2 =>
            {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
}

async fn wait_for_pid_and_output(pid_file: &Path, out_path: &Path) -> Option<u32> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if out_path.exists() {
            if let Ok(pid_text) = fs::read_to_string(pid_file) {
                if let Ok(pid) = pid_text.trim().parse::<u32>() {
                    return Some(pid);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    None
}

#[tokio::test]
async fn test_ffmpeg_pipe_streams_frames_and_cleans_up_on_cancel() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Missing binary returns VideoExportError::FfmpegNotFound with apt install hint
    let missing_bin = tmp.path().join("no-such-ffmpeg");
    let missing_out = tmp.path().join("missing.mp4");
    let err = match FfmpegVideoPipe::spawn_with_binary(
        &missing_bin,
        64,
        48,
        60,
        VideoOutputFormat::Mp4,
        missing_out,
        3,
    ) {
        Ok(_) => panic!("expected FfmpegNotFound error"),
        Err(err) => err,
    };
    assert!(matches!(err, VideoExportError::FfmpegNotFound));
    assert!(
        err.to_string().contains("sudo apt install ffmpeg"),
        "unexpected error message: {err}"
    );

    // Verify exact CLI arguments for MP4 and WebM
    let mp4_args = build_ffmpeg_args(1280, 720, 60, VideoOutputFormat::Mp4, Path::new("out.mp4"));
    assert_eq!(
        mp4_args,
        vec![
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "1280x720",
            "-r",
            "60",
            "-i",
            "pipe:0",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            "out.mp4",
        ]
    );
    let webm_args = build_ffmpeg_args(
        720,
        1280,
        30,
        VideoOutputFormat::Webm,
        Path::new("out.webm"),
    );
    assert_eq!(
        webm_args,
        vec![
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "720x1280",
            "-r",
            "30",
            "-i",
            "pipe:0",
            "-c:v",
            "libvpx-vp9",
            "-b:v",
            "0",
            "-crf",
            "30",
            "-pix_fmt",
            "yuv420p",
            "out.webm",
        ]
    );

    // Invalid dimensions/fps/capacity return VideoExportError::InvalidConfig
    for (w, h, fps, cap) in [
        (0, 48, 60, 3),
        (64, 0, 60, 3),
        (64, 48, 0, 3),
        (64, 48, 60, 0),
    ] {
        let cfg_err = FfmpegVideoPipe::spawn_with_binary(
            &missing_bin,
            w,
            h,
            fps,
            VideoOutputFormat::Mp4,
            tmp.path().join("invalid.mp4"),
            cap,
        )
        .err()
        .expect("expected InvalidConfig");
        assert!(matches!(cfg_err, VideoExportError::InvalidConfig(_)));
    }

    // 2. Mock ffmpeg script reads raw RGBA frames from stdin and writes them to output path
    let mock_ffmpeg = tmp.path().join("mock_ffmpeg.sh");
    let width = 32;
    let height = 24;
    let out_path = tmp.path().join("recorded.mp4");
    let pipe = spawn_mock_ffmpeg_pipe(
        &mock_ffmpeg,
        "#!/bin/sh\nfor last; do true; done\ncat > \"$last\"\n",
        width,
        height,
        60,
        VideoOutputFormat::Mp4,
        out_path.clone(),
        3,
    )
    .expect("spawn mock ffmpeg pipe");

    let frame_bytes = (width * height * 4) as usize;
    let sender = pipe.frame_sender();
    for idx in 0..4u8 {
        let frame = vec![idx.wrapping_add(17); frame_bytes];
        sender.send(frame).await.expect("send frame");
    }
    drop(sender);

    let finished_path = pipe.finish().await.expect("finish pipe");
    assert_eq!(finished_path, out_path);
    let written = fs::read(&finished_path).expect("read mock output");
    assert_eq!(written.len(), 4 * frame_bytes);

    // 3. Blocking mock process is immediately killed on cancel() and partial output is deleted
    let blocking_ffmpeg = tmp.path().join("blocking_ffmpeg.sh");
    let pid_file = tmp.path().join("blocking.pid");
    let partial_out = tmp.path().join("partial.mp4");
    let cancel_pipe = spawn_mock_ffmpeg_pipe(
        &blocking_ffmpeg,
        &format!(
            "#!/bin/sh\nfor last; do true; done\necho $$ > \"{}\"\nprintf 'partial-bytes' > \"$last\"\nexec sleep 30\n",
            pid_file.display()
        ),
        width,
        height,
        60,
        VideoOutputFormat::Mp4,
        partial_out.clone(),
        3,
    )
    .expect("spawn blocking mock ffmpeg");

    let pid = wait_for_pid_and_output(&pid_file, &partial_out)
        .await
        .expect("partial output and pid file were never created");

    let cancel_started = Instant::now();
    cancel_pipe.cancel().await;
    assert!(
        cancel_started.elapsed() < Duration::from_secs(3),
        "cancel() took too long"
    );
    assert!(
        !partial_out.exists(),
        "partial output file should have been deleted on cancel"
    );
    assert!(
        !PathBuf::from(format!("/proc/{pid}")).exists(),
        "mock ffmpeg process {pid} should be reaped with no zombie left"
    );

    // 4. Non-zero exit returns EncodingFailed with stderr and cleans up partial file
    let failing_ffmpeg = tmp.path().join("failing_ffmpeg.sh");
    let failed_out = tmp.path().join("failed.mp4");
    let fail_pipe = spawn_mock_ffmpeg_pipe(
        &failing_ffmpeg,
        "#!/bin/sh\nfor last; do true; done\nprintf 'partial' > \"$last\"\necho 'simulated encoder error' >&2\nexit 2\n",
        width,
        height,
        60,
        VideoOutputFormat::Mp4,
        failed_out.clone(),
        3,
    )
    .expect("spawn failing mock ffmpeg");
    let err = fail_pipe
        .finish()
        .await
        .expect_err("expected EncodingFailed");
    match err {
        VideoExportError::EncodingFailed { code, stderr } => {
            assert_eq!(code, Some(2));
            assert!(
                stderr.contains("simulated encoder error"),
                "unexpected stderr: {stderr}"
            );
        }
        other => panic!("expected EncodingFailed, got {other:?}"),
    }
    assert!(!failed_out.exists(), "failed output should be cleaned up");

    // 5. Dropping FfmpegVideoPipe without finish()/cancel() terminates child and cleans up
    let drop_pid_file = tmp.path().join("drop.pid");
    let drop_out = tmp.path().join("dropped.mp4");
    let drop_ffmpeg = tmp.path().join("drop_ffmpeg.sh");
    let drop_pipe = spawn_mock_ffmpeg_pipe(
        &drop_ffmpeg,
        &format!(
            "#!/bin/sh\nfor last; do true; done\necho $$ > \"{}\"\nprintf 'drop-partial' > \"$last\"\nexec sleep 30\n",
            drop_pid_file.display()
        ),
        width,
        height,
        60,
        VideoOutputFormat::Mp4,
        drop_out.clone(),
        3,
    )
    .expect("spawn drop mock ffmpeg");

    let drop_pid = wait_for_pid_and_output(&drop_pid_file, &drop_out)
        .await
        .expect("drop mock output and pid file were never created");
    drop(drop_pipe);

    let reap_deadline = Instant::now() + Duration::from_secs(3);
    while (drop_out.exists() || PathBuf::from(format!("/proc/{drop_pid}")).exists())
        && Instant::now() < reap_deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !drop_out.exists(),
        "dropped pipe should clean up partial output"
    );
    assert!(
        !PathBuf::from(format!("/proc/{drop_pid}")).exists(),
        "dropped pipe should kill & reap child process {drop_pid}"
    );
}

#[tokio::test]
async fn test_ffmpeg_pipe_dropped_finish_future_kills_child_and_cleans_partial_output() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pid_file = tmp.path().join("timeout.pid");
    let out_path = tmp.path().join("timeout_partial.mp4");
    let blocking_ffmpeg = tmp.path().join("timeout_blocking_ffmpeg.sh");

    let pipe = spawn_mock_ffmpeg_pipe(
        &blocking_ffmpeg,
        &format!(
            "#!/bin/sh\nfor last; do true; done\necho $$ > \"{}\"\nprintf 'partial-frame-data' > \"$last\"\nexec sleep 30\n",
            pid_file.display()
        ),
        32,
        24,
        60,
        VideoOutputFormat::Mp4,
        out_path.clone(),
        3,
    )
    .expect("spawn blocking mock ffmpeg");

    let pid = wait_for_pid_and_output(&pid_file, &out_path)
        .await
        .expect("mock ffmpeg should create partial output and pid file");

    // Drop the `finish()` future mid-await via a short timeout.
    let timeout_res = tokio::time::timeout(Duration::from_millis(80), pipe.finish()).await;
    assert!(
        timeout_res.is_err(),
        "finish() should have timed out and dropped mid-await"
    );

    let reap_deadline = Instant::now() + Duration::from_secs(3);
    while (out_path.exists() || PathBuf::from(format!("/proc/{pid}")).exists())
        && Instant::now() < reap_deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert!(
        !out_path.exists(),
        "partial output file should be deleted after dropping finish() mid-await"
    );
    assert!(
        !PathBuf::from(format!("/proc/{pid}")).exists(),
        "mock ffmpeg process {pid} should be terminated and reaped with no zombie left"
    );
}

#[test]
fn test_synthesize_wav_pcm16_valid_riff_headers_and_nonzero_samples() {
    let cues = [
        SoundCue::TimerReady,
        SoundCue::TimerStop,
        SoundCue::RecordFanfare,
        SoundCue::CubeMoveTick,
        SoundCue::MascotClick,
    ];

    for cue in cues {
        let wav = synthesize_wav_pcm16(cue);
        assert!(wav.len() > 44, "wav for {cue:?} should contain samples");
        assert_eq!(&wav[0..4], b"RIFF");
        let chunk_size = u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]) as usize;
        assert_eq!(wav.len(), chunk_size + 8);
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        let fmt_size = u32::from_le_bytes([wav[16], wav[17], wav[18], wav[19]]);
        assert_eq!(fmt_size, 16);
        let audio_format = u16::from_le_bytes([wav[20], wav[21]]);
        assert_eq!(audio_format, 1); // PCM
        let channels = u16::from_le_bytes([wav[22], wav[23]]);
        assert_eq!(channels, 1);
        let sample_rate = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
        assert_eq!(sample_rate, 22_050);
        let byte_rate = u32::from_le_bytes([wav[28], wav[29], wav[30], wav[31]]);
        assert_eq!(byte_rate, 22_050 * 2);
        let block_align = u16::from_le_bytes([wav[32], wav[33]]);
        assert_eq!(block_align, 2);
        let bits_per_sample = u16::from_le_bytes([wav[34], wav[35]]);
        assert_eq!(bits_per_sample, 16);
        assert_eq!(&wav[36..40], b"data");
        let data_size = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]) as usize;
        assert_eq!(wav.len(), 44 + data_size);
        assert_eq!(data_size % 2, 0);

        let (chunks, remainder) = wav[44..].as_chunks::<2>();
        assert!(remainder.is_empty());
        let mut max_abs_sample = 0i32;
        for chunk in chunks {
            let sample = i16::from_le_bytes(*chunk);
            max_abs_sample = max_abs_sample.max(i32::from(sample).abs());
        }
        assert!(
            max_abs_sample > 100,
            "expected audible non-zero PCM amplitude for {cue:?}, got max_abs={max_abs_sample}"
        );

        // Disabled playback must return immediately with zero side effects
        play_sound_cue(cue, false);
    }

    if let Some((name, path)) = detect_audio_player() {
        assert!(["pw-play", "paplay", "aplay"].contains(&name));
        assert!(path.is_file());
    }
}
