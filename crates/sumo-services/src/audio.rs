//! Pure-Rust 22050 Hz mono 16-bit PCM WAV synthesizer and on-demand Linux cue playback.
//!
//! Zero C audio `-dev` libraries and zero persistent background threads: each enabled cue
//! spawns a short-lived worker thread (bounded by [`MAX_CONCURRENT_PLAYBACKS`]) that pipes
//! synthesized WAV bytes to `pw-play`, `paplay`, or `aplay`, reaps the child process, and exits.

use std::f64::consts::TAU;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const SAMPLE_RATE: u32 = 22_050;
const CHANNELS: u16 = 1;
const BITS_PER_SAMPLE: u16 = 16;
const MASTER_GAIN_SCALE: f64 = 2.0;
const MAX_CONCURRENT_PLAYBACKS: usize = 4;

static ACTIVE_PLAYBACKS: AtomicUsize = AtomicUsize::new(0);

/// Discrete UI and cube interaction sound cues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundCue {
    TimerReady,
    TimerStop,
    RecordFanfare,
    CubeMoveTick,
    MascotClick,
}

#[derive(Debug, Clone, Copy)]
enum WaveShape {
    Sine,
    Triangle,
}

#[derive(Debug, Clone, Copy)]
struct ToneSpec {
    freq: f64,
    end_freq: Option<f64>,
    delay_sec: f64,
    duration_sec: f64,
    wave: WaveShape,
    gain: f64,
}

const fn tone(
    freq: f64,
    end_freq: Option<f64>,
    delay_sec: f64,
    duration_sec: f64,
    wave: WaveShape,
    gain: f64,
) -> ToneSpec {
    ToneSpec {
        freq,
        end_freq,
        delay_sec,
        duration_sec,
        wave,
        gain,
    }
}

const TIMER_READY_TONES: &[ToneSpec] =
    &[tone(587.33, Some(783.99), 0.0, 0.08, WaveShape::Sine, 0.08)];

const TIMER_STOP_TONES: &[ToneSpec] = &[
    tone(659.25, None, 0.0, 0.08, WaveShape::Sine, 0.08),
    tone(880.0, None, 0.065, 0.11, WaveShape::Sine, 0.085),
];

const RECORD_FANFARE_TONES: &[ToneSpec] = &[
    tone(523.25, None, 0.0, 0.12, WaveShape::Triangle, 0.11),
    tone(659.25, None, 0.08, 0.12, WaveShape::Triangle, 0.11),
    tone(783.99, None, 0.16, 0.13, WaveShape::Triangle, 0.11),
    tone(1046.50, None, 0.24, 0.34, WaveShape::Triangle, 0.12),
    tone(1318.50, None, 0.30, 0.32, WaveShape::Sine, 0.08),
    tone(1567.98, None, 0.36, 0.38, WaveShape::Sine, 0.075),
];

const CUBE_MOVE_TICK_TONES: &[ToneSpec] = &[tone(
    920.0,
    Some(520.0),
    0.0,
    0.045,
    WaveShape::Triangle,
    0.075,
)];

const MASCOT_CLICK_TONES: &[ToneSpec] = &[
    tone(620.0, Some(860.0), 0.0, 0.09, WaveShape::Sine, 0.085),
    tone(930.0, Some(1080.0), 0.055, 0.07, WaveShape::Triangle, 0.05),
];

fn cue_tones(cue: SoundCue) -> &'static [ToneSpec] {
    match cue {
        SoundCue::TimerReady => TIMER_READY_TONES,
        SoundCue::TimerStop => TIMER_STOP_TONES,
        SoundCue::RecordFanfare => RECORD_FANFARE_TONES,
        SoundCue::CubeMoveTick => CUBE_MOVE_TICK_TONES,
        SoundCue::MascotClick => MASCOT_CLICK_TONES,
    }
}

fn sample_waveform(wave: WaveShape, phase: f64) -> f64 {
    match wave {
        WaveShape::Sine => (phase * TAU).sin(),
        WaveShape::Triangle => 4.0 * (phase - (phase + 0.5).floor()).abs() - 1.0,
    }
}

fn render_tone_into_mix(mix: &mut [f64], spec: ToneSpec) {
    let sample_rate_f = f64::from(SAMPLE_RATE);
    let start_idx = ((spec.delay_sec.max(0.0)) * sample_rate_f).round() as usize;
    let total_samples = ((spec.duration_sec.max(0.005)) * sample_rate_f).round() as usize;
    if total_samples == 0 || start_idx >= mix.len() {
        return;
    }

    let duration = (total_samples as f64) / sample_rate_f;
    let attack = (duration * 0.25).clamp(0.003, 0.025);
    let decay_span = (duration - attack).max(0.001);
    let tail_fade = (duration * 0.15).clamp(0.002, 0.006);
    let peak = spec.gain.clamp(0.0, 0.18) * MASTER_GAIN_SCALE;
    let end_freq = spec.end_freq.unwrap_or(spec.freq).max(40.0);
    let start_freq = spec.freq.max(40.0);

    let mut phase = 0.0f64;
    let available = mix.len().saturating_sub(start_idx).min(total_samples);

    for offset in 0..available {
        let t = (offset as f64) / sample_rate_f;
        let progress = (t / duration).clamp(0.0, 1.0);
        let inst_freq = if (end_freq - start_freq).abs() < f64::EPSILON {
            start_freq
        } else {
            start_freq * (end_freq / start_freq).powf(progress)
        };

        let attack_env = if t < attack {
            (t / attack).clamp(0.0, 1.0)
        } else {
            let decay_t = t - attack;
            (-6.5 * (decay_t / decay_span)).exp()
        };
        let remaining = (duration - t).max(0.0);
        let tail_env = if remaining < tail_fade {
            (remaining / tail_fade).clamp(0.0, 1.0)
        } else {
            1.0
        };

        let amp = peak * attack_env * tail_env;
        mix[start_idx + offset] += sample_waveform(spec.wave, phase) * amp;
        phase = (phase + inst_freq / sample_rate_f).rem_euclid(1.0);
    }
}

/// Synthesizes a complete 22050 Hz mono 16-bit PCM WAV buffer with a 44-byte RIFF header.
pub fn synthesize_wav_pcm16(cue: SoundCue) -> Vec<u8> {
    let tones = cue_tones(cue);
    let max_end_sec = tones
        .iter()
        .map(|t| t.delay_sec + t.duration_sec)
        .fold(0.05f64, f64::max)
        + 0.01;
    let sample_count = ((max_end_sec * f64::from(SAMPLE_RATE)).ceil() as usize).max(1);
    let mut mix = vec![0.0f64; sample_count];

    for &spec in tones {
        render_tone_into_mix(&mut mix, spec);
    }

    let data_bytes = sample_count * usize::from(BITS_PER_SAMPLE / 8);
    let chunk_size = (36 + data_bytes) as u32;
    let byte_rate = SAMPLE_RATE * u32::from(CHANNELS) * u32::from(BITS_PER_SAMPLE / 8);
    let block_align = CHANNELS * (BITS_PER_SAMPLE / 8);

    let mut wav = Vec::with_capacity(44 + data_bytes);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&chunk_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_bytes as u32).to_le_bytes());

    for sample in mix {
        let clamped = if sample.is_finite() {
            sample.clamp(-0.98, 0.98)
        } else {
            0.0
        };
        let pcm = (clamped * f64::from(i16::MAX)).round() as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }

    wav
}

/// Searches `PATH` in preference order (`pw-play` -> `paplay` -> `aplay`) for a Linux CLI audio player.
pub fn detect_audio_player() -> Option<(&'static str, PathBuf)> {
    for name in ["pw-play", "paplay", "aplay"] {
        if let Some(path) = crate::find_executable_in_path(name) {
            return Some((name, path));
        }
    }
    None
}

struct PlaybackSlotGuard;

impl Drop for PlaybackSlotGuard {
    fn drop(&mut self) {
        ACTIVE_PLAYBACKS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_playback_slot() -> Option<PlaybackSlotGuard> {
    let mut current = ACTIVE_PLAYBACKS.load(Ordering::Acquire);
    loop {
        if current >= MAX_CONCURRENT_PLAYBACKS {
            return None;
        }
        match ACTIVE_PLAYBACKS.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Some(PlaybackSlotGuard),
            Err(observed) => current = observed,
        }
    }
}

fn player_cli_args(player_name: &str) -> &'static [&'static str] {
    match player_name {
        "aplay" => &["-q", "-t", "wav", "-"],
        _ => &["-"],
    }
}

/// Plays `cue` asynchronously via a short-lived background thread when `enabled` is `true`.
///
/// Returns immediately with zero threads or processes spawned when `enabled` is `false`.
pub fn play_sound_cue(cue: SoundCue, enabled: bool) {
    if !enabled {
        return;
    }

    let Some((player_name, player_path)) = detect_audio_player() else {
        return;
    };
    let Some(slot_guard) = try_acquire_playback_slot() else {
        return;
    };

    let _ = std::thread::Builder::new()
        .name("sumo-audio-cue".to_string())
        .spawn(move || {
            let _guard = slot_guard;
            let wav = synthesize_wav_pcm16(cue);

            let mut cmd = Command::new(&player_path);
            cmd.args(player_cli_args(player_name))
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());

            if let Ok(mut child) = cmd.spawn() {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(&wav);
                }
                let _ = child.wait();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_player_cli_args_match_linux_tools() {
        assert_eq!(player_cli_args("pw-play"), &["-"]);
        assert_eq!(player_cli_args("paplay"), &["-"]);
        assert_eq!(player_cli_args("aplay"), &["-q", "-t", "wav", "-"]);
    }
}
