//! WCA random scramble generator, 1.0s hold/instant timer state machine, and Ao5/Ao12 statistics.

use rand::{Rng, RngExt};

use crate::domain::{CubeMode, SolvePenalty, SolveRecord, TimerStartMode};

/// Standard WCA hold duration required to arm the timer (`1000 ms`).
pub const HOLD_THRESHOLD_MS: u64 = 1000;

/// Penalty added for WCA `+2` solves (`2000 ms`).
pub const PLUS2_PENALTY_MS: u64 = 2000;

const MODIFIERS: [&str; 3] = ["", "'", "2"];
const FACES_2X2: [&str; 3] = ["U", "R", "F"];
const FACES_3X3: [&str; 6] = ["U", "D", "R", "L", "F", "B"];
const FACES_4X4: [&str; 9] = ["U", "D", "R", "L", "F", "B", "Uw", "Rw", "Fw"];

const fn axis_group(face: &str) -> u8 {
    match face.as_bytes() {
        b"U" | b"D" | b"Uw" => 0,
        b"R" | b"L" | b"Rw" => 1,
        b"F" | b"B" | b"Fw" => 2,
        _ => 255,
    }
}

/// Generates a WCA-style random scramble for `mode`.
///
/// Lengths: 9–11 moves for `2x2`, 20 moves for `3x3`, and 40 moves for `4x4`.
/// Never emits consecutive moves on the same face or redundant three-move same-axis
/// triples (such as `R L R` or `U D U`).
pub fn generate_scramble(mode: CubeMode, rng: &mut impl Rng) -> String {
    let (faces, length): (&[&str], usize) = match mode {
        CubeMode::Cube2x2 => (&FACES_2X2, rng.random_range(9..=11)),
        CubeMode::Cube3x3 => (&FACES_3X3, 20),
        CubeMode::Cube4x4 => (&FACES_4X4, 40),
    };

    let mut result = Vec::with_capacity(length);
    let mut prev_face: Option<&str> = None;
    let mut prev_prev_face: Option<&str> = None;

    while result.len() < length {
        let face = faces[rng.random_range(0..faces.len())];
        if prev_face == Some(face) {
            continue;
        }
        if let (Some(p1), Some(p2)) = (prev_face, prev_prev_face) {
            let ax = axis_group(face);
            if ax == axis_group(p1) && ax == axis_group(p2) {
                continue;
            }
        }

        let modifier = MODIFIERS[rng.random_range(0..MODIFIERS.len())];
        result.push(format!("{face}{modifier}"));
        prev_prev_face = prev_face;
        prev_face = Some(face);
    }

    result.join(" ")
}

/// Current lifecycle phase of [`TimerMachine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimerPhase {
    #[default]
    Idle,
    Holding {
        started_at_ms: u64,
    },
    Ready,
    Running {
        started_at_ms: u64,
    },
    Stopped {
        elapsed_ms: u64,
    },
}

/// Deterministic WCA speedcubing timer state machine supporting 1.0s hold-to-ready and instant modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerMachine {
    start_mode: TimerStartMode,
    hold_threshold_ms: u64,
    phase: TimerPhase,
}

impl Default for TimerMachine {
    fn default() -> Self {
        Self::new(TimerStartMode::Hold)
    }
}

impl TimerMachine {
    /// Creates a new timer machine with the standard `1000 ms` hold threshold.
    pub const fn new(start_mode: TimerStartMode) -> Self {
        Self {
            start_mode,
            hold_threshold_ms: HOLD_THRESHOLD_MS,
            phase: TimerPhase::Idle,
        }
    }

    /// Creates a new timer machine with a custom hold threshold in milliseconds.
    pub const fn with_hold_threshold(start_mode: TimerStartMode, hold_threshold_ms: u64) -> Self {
        Self {
            start_mode,
            hold_threshold_ms,
            phase: TimerPhase::Idle,
        }
    }

    /// Current timer phase.
    pub const fn phase(&self) -> TimerPhase {
        self.phase
    }

    /// Configured trigger start mode (`Hold` or `Instant`).
    pub const fn start_mode(&self) -> TimerStartMode {
        self.start_mode
    }

    /// Updates the trigger start mode for subsequent solves.
    pub fn set_start_mode(&mut self, start_mode: TimerStartMode) {
        self.start_mode = start_mode;
    }

    /// Configured hold threshold in milliseconds (`1000 ms` by default).
    pub const fn hold_threshold_ms(&self) -> u64 {
        self.hold_threshold_ms
    }

    /// Resets the timer back to [`TimerPhase::Idle`].
    pub fn reset(&mut self) -> TimerPhase {
        self.phase = TimerPhase::Idle;
        self.phase
    }

    /// Handles a key/pointer press event at monotonic timestamp `now_ms`.
    pub fn press(&mut self, now_ms: u64) -> TimerPhase {
        match self.phase {
            TimerPhase::Idle | TimerPhase::Stopped { .. } => {
                self.phase = match self.start_mode {
                    TimerStartMode::Instant => TimerPhase::Running {
                        started_at_ms: now_ms,
                    },
                    TimerStartMode::Hold => TimerPhase::Holding {
                        started_at_ms: now_ms,
                    },
                };
            }
            TimerPhase::Holding { started_at_ms } => {
                if now_ms.saturating_sub(started_at_ms) >= self.hold_threshold_ms {
                    self.phase = TimerPhase::Ready;
                }
            }
            TimerPhase::Ready => {}
            TimerPhase::Running { started_at_ms } => {
                self.phase = TimerPhase::Stopped {
                    elapsed_ms: now_ms.saturating_sub(started_at_ms),
                };
            }
        }
        self.phase
    }

    /// Advances hold readiness evaluation at monotonic timestamp `now_ms`.
    pub fn tick(&mut self, now_ms: u64) -> TimerPhase {
        if let TimerPhase::Holding { started_at_ms } = self.phase {
            if now_ms.saturating_sub(started_at_ms) >= self.hold_threshold_ms {
                self.phase = TimerPhase::Ready;
            }
        }
        self.phase
    }

    /// Handles a key/pointer release event at monotonic timestamp `now_ms`.
    pub fn release(&mut self, now_ms: u64) -> TimerPhase {
        match self.phase {
            TimerPhase::Holding { started_at_ms } => {
                if now_ms.saturating_sub(started_at_ms) >= self.hold_threshold_ms {
                    self.phase = TimerPhase::Running {
                        started_at_ms: now_ms,
                    };
                } else {
                    self.phase = TimerPhase::Idle;
                }
            }
            TimerPhase::Ready => {
                self.phase = TimerPhase::Running {
                    started_at_ms: now_ms,
                };
            }
            TimerPhase::Idle | TimerPhase::Running { .. } | TimerPhase::Stopped { .. } => {}
        }
        self.phase
    }

    /// Explicitly stops a running timer (e.g. smart-cube solve completion).
    pub fn stop(&mut self, now_ms: u64) -> TimerPhase {
        if let TimerPhase::Running { started_at_ms } = self.phase {
            self.phase = TimerPhase::Stopped {
                elapsed_ms: now_ms.saturating_sub(started_at_ms),
            };
        }
        self.phase
    }

    /// Returns active or final elapsed time in milliseconds at `now_ms`.
    pub const fn elapsed_ms(&self, now_ms: u64) -> u64 {
        match self.phase {
            TimerPhase::Running { started_at_ms } => now_ms.saturating_sub(started_at_ms),
            TimerPhase::Stopped { elapsed_ms } => elapsed_ms,
            TimerPhase::Idle | TimerPhase::Holding { .. } | TimerPhase::Ready => 0,
        }
    }
}

/// Aggregated WCA timer statistics for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TimerStats {
    pub count: usize,
    pub best_ms: Option<u64>,
    pub ao5_ms: Option<u64>,
    pub ao12_ms: Option<u64>,
    pub mean_ms: Option<u64>,
}

/// Returns the effective solve duration in milliseconds (`None` for DNF, `+2000 ms` for `+2`).
pub const fn effective_solve_time_ms(solve: &SolveRecord) -> Option<u64> {
    match solve.penalty {
        SolvePenalty::Ok => Some(solve.time_ms),
        SolvePenalty::Plus2 => Some(solve.time_ms.saturating_add(PLUS2_PENALTY_MS)),
        SolvePenalty::Dnf => None,
    }
}

fn rounded_average(values: &[u64]) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let sum: u128 = values.iter().map(|&v| u128::from(v)).sum();
    let count = values.len() as u128;
    Some(((sum + count / 2) / count) as u64)
}

fn compute_trimmed_average(slice: &[SolveRecord]) -> Option<u64> {
    if slice.is_empty() {
        return None;
    }

    let mut valid_values = Vec::with_capacity(slice.len());
    let mut dnf_count = 0usize;

    for solve in slice {
        match effective_solve_time_ms(solve) {
            Some(ms) => valid_values.push(ms),
            None => dnf_count += 1,
        }
    }

    // WCA trimmed average drops ceil(5%) fastest and ceil(5%) slowest (at least 1 each).
    let trim_each = slice.len().div_ceil(20).max(1);
    if dnf_count > trim_each {
        return None;
    }

    valid_values.sort_unstable();
    let high_valid_to_trim = trim_each.saturating_sub(dnf_count);
    let end = valid_values.len().saturating_sub(high_valid_to_trim);
    let kept = valid_values.get(trim_each..end).unwrap_or(&[]);
    rounded_average(kept)
}

/// Computes WCA session statistics from `solves` ordered newest-first (`solves[..5]` for Ao5,
/// `solves[..12]` for Ao12).
pub fn compute_timer_stats(solves: &[SolveRecord]) -> TimerStats {
    let count = solves.len();
    let mut best_ms: Option<u64> = None;
    let mut valid_sum: u128 = 0;
    let mut valid_count: u128 = 0;

    for solve in solves {
        if let Some(eff) = effective_solve_time_ms(solve) {
            valid_sum += u128::from(eff);
            valid_count += 1;
            best_ms = Some(best_ms.map_or(eff, |prev| prev.min(eff)));
        }
    }

    let mean_ms = valid_sum
        .checked_add(valid_count / 2)
        .and_then(|num| num.checked_div(valid_count))
        .map(|v| v as u64);

    let ao5_ms = if count >= 5 {
        compute_trimmed_average(&solves[..5])
    } else {
        None
    };

    let ao12_ms = if count >= 12 {
        compute_trimmed_average(&solves[..12])
    } else {
        None
    };

    TimerStats {
        count,
        best_ms,
        ao5_ms,
        ao12_ms,
        mean_ms,
    }
}

/// Computes the best rolling Ao5 across `solves`, ignoring DNF averages.
pub fn compute_best_ao5(solves: &[SolveRecord]) -> Option<u64> {
    if solves.len() < 5 {
        return None;
    }
    solves.windows(5).filter_map(compute_trimmed_average).min()
}

/// Formats milliseconds in WCA centisecond notation (e.g. `12.34`, `1:05.43`, `14.34+`, `DNF`).
pub fn format_timer_ms(ms: Option<u64>, penalty: SolvePenalty) -> String {
    if penalty == SolvePenalty::Dnf {
        return "DNF".to_string();
    }
    let Some(raw_ms) = ms else {
        return "--".to_string();
    };

    let effective = if penalty == SolvePenalty::Plus2 {
        raw_ms.saturating_add(PLUS2_PENALTY_MS)
    } else {
        raw_ms
    };

    let total_cs = effective / 10;
    let cs = total_cs % 100;
    let total_seconds = total_cs / 100;
    let seconds = total_seconds % 60;
    let minutes = total_seconds / 60;

    let base = if minutes > 0 {
        format!("{minutes}:{seconds:02}.{cs:02}")
    } else {
        format!("{seconds}.{cs:02}")
    };

    if penalty == SolvePenalty::Plus2 {
        format!("{base}+")
    } else {
        base
    }
}
