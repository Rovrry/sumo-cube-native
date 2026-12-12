//! Deterministic L1–L3 local CFOP solve analyzer, LLM prompt builder, and report merger.
//!
//! Architecture:
//! - **L1 (Process & Observation Pauses)**: Color-neutral 3D CFOP phase splitting
//!   (`Cross` / `F2L` / `OLL` / `PLL`) across all 6 bottom orientations + adaptive pause detection.
//! - **L2 (Execution Fluency & Mistakes)**: Backtracks (`R R'`), unmerged same-face turns (`U U`),
//!   excessive AUF hesitation spins (`U U2 U'`), whole-cube rotations (`x/y/z`), net vs overall TPS,
//!   and 0–100 fluency scoring.
//! - **L3 (Coaching Summary & Drills)**: Deterministic offline coaching synthesis plus prompt
//!   construction, streaming JSON preview extraction, and external LLM report merging.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cube::simulator::{CubeState, Cubie, FaceColor, FaceDir};
use crate::cube::transforms::expand_moves_for_mode;
use crate::domain::{AppLocale, CubeMode};

/// CFOP solve phase identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CfopPhaseId {
    Cross,
    F2l,
    Oll,
    Pll,
}

impl CfopPhaseId {
    /// Human-readable Chinese phase label.
    pub const fn label_zh(self) -> &'static str {
        match self {
            CfopPhaseId::Cross => "Cross 十字",
            CfopPhaseId::F2l => "F2L 前两层",
            CfopPhaseId::Oll => "OLL 顶层翻色",
            CfopPhaseId::Pll => "PLL 顶层归位",
        }
    }

    /// Uppercase short code (`"CROSS"`, `"F2L"`, `"OLL"`, `"PLL"`).
    pub const fn as_upper(self) -> &'static str {
        match self {
            CfopPhaseId::Cross => "CROSS",
            CfopPhaseId::F2l => "F2L",
            CfopPhaseId::Oll => "OLL",
            CfopPhaseId::Pll => "PLL",
        }
    }
}

/// Phase duration/efficiency rating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhaseRating {
    Excellent,
    Good,
    Slow,
    Bottleneck,
    Skipped,
}

/// Pause threshold calculation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PauseThresholdMode {
    #[default]
    Auto,
    Manual,
}

/// Source of per-move timing breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TimingSource {
    SmartCubeTimestamps,
    EstimatedByMoves,
}

/// Supported external LLM gateway API protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AiApiProtocol {
    OpenaiCompat,
    Anthropic,
    Ollama,
}

/// External LLM reasoning depth setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AiThinkingDepth {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

impl AiThinkingDepth {
    /// Canonical lowercase identifier string.
    pub const fn as_str(self) -> &'static str {
        match self {
            AiThinkingDepth::Off => "off",
            AiThinkingDepth::Low => "low",
            AiThinkingDepth::Medium => "medium",
            AiThinkingDepth::High => "high",
        }
    }
}

/// Impact level of an optimization suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImpactLevel {
    High,
    Medium,
    Low,
}

/// Scope of an optimization suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SuggestionPhase {
    Cross,
    F2l,
    Oll,
    Pll,
    General,
}

/// Input parameters for detailed local L1–L3 solve analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolveAnalysisInput {
    pub title: String,
    pub scramble: String,
    pub inspection: Option<String>,
    pub solution: String,
    pub total_duration_ms: u64,
    pub move_timestamps_ms: Option<Vec<u64>>,
    pub pause_threshold_mode: PauseThresholdMode,
    pub custom_pause_threshold_ms: Option<u64>,
}

/// Per-phase CFOP metrics in L1 analysis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CfopPhaseBreakdown {
    pub id: CfopPhaseId,
    pub label: String,
    pub moves: Vec<String>,
    pub move_count: usize,
    pub duration_ms: u64,
    pub pause_ms: u64,
    pub share_percent: f64,
    pub tps: f64,
    pub ideal_share_range: [u8; 2],
    pub rating: PhaseRating,
    pub note: String,
}

/// Individual observation pause detected between consecutive moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseEvent {
    pub move_index: usize,
    pub phase: CfopPhaseId,
    pub duration_ms: u64,
    pub before_move: String,
    pub after_move: String,
}

/// L1 process breakdown and observation pause telemetry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct L1ProcessAnalysis {
    pub timing_source: TimingSource,
    pub detected_cross_color: Option<FaceColor>,
    pub phases: Vec<CfopPhaseBreakdown>,
    pub effective_pause_threshold_ms: u64,
    pub total_pause_ms: u64,
    pub pause_share_percent: f64,
    pub pause_count: usize,
    pub longest_pause_ms: u64,
    pub pause_events: Vec<PauseEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_insight: Option<String>,
}

/// L2 execution fluency and mistake metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct L2ExecutionAnalysis {
    pub fluency_score: u8,
    pub overall_tps: f64,
    pub execution_tps: f64,
    pub tps_stability_label: String,
    pub rotation_count: usize,
    pub backtrack_count: usize,
    pub unmerged_same_face_count: usize,
    pub excessive_auf_count: usize,
    pub total_error_count: usize,
    pub error_details: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_insight: Option<String>,
}

/// Single actionable coaching suggestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimizationSuggestion {
    pub id: String,
    pub phase: SuggestionPhase,
    pub title: String,
    pub detail: String,
    pub impact: ImpactLevel,
}

/// Targeted practice drill recommendation mapped to a library module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetedDrillPlan {
    pub id: String,
    pub title: String,
    pub target_module: String,
    pub reason: String,
    pub goal: String,
}

/// Optional improved alternative sequence suggested by external AI coaching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlternativeSolutionNote {
    pub phase_label: String,
    pub original_moves: String,
    pub suggested_moves: String,
    pub explanation: String,
}

/// L3 coaching summary, alternative moves, optimization tips, and targeted drills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct L3SummaryOptimization {
    pub bottleneck_phase: Option<CfopPhaseId>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alternative_solution: Option<AlternativeSolutionNote>,
    pub optimization_tips: Vec<OptimizationSuggestion>,
    pub targeted_drills: Vec<TargetedDrillPlan>,
}

/// Provenance metadata for local vs external LLM coaching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiLlmMeta {
    pub used_external_llm: bool,
    pub provider_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<AiApiProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_depth: Option<AiThinkingDepth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

/// Complete L1–L3 solve analysis report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSolveAnalysisReport {
    pub generated_at: String,
    pub solve_title: String,
    pub total_duration_ms: u64,
    pub total_moves: usize,
    pub solved: bool,
    pub l1: L1ProcessAnalysis,
    pub l2: L2ExecutionAnalysis,
    pub l3: L3SummaryOptimization,
    pub llm_meta: AiLlmMeta,
    pub llm_prompt_payload: String,
}

/// Summary of move-sequence mistakes and whole-cube rotations for L2 analysis.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MoveMistakeSummary {
    pub rotation_count: usize,
    pub backtrack_count: usize,
    pub unmerged_same_face_count: usize,
    pub excessive_auf_count: usize,
    pub total_error_count: usize,
    pub error_details: Vec<String>,
}

/// Partial prose preview extracted incrementally from streaming LLM JSON output.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StreamingCoachingPreview {
    pub l1: Option<String>,
    pub l2: Option<String>,
    pub l3: Option<String>,
    pub raw_fallback: Option<String>,
}

/// Metadata attached when merging external LLM coaching into a local report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalLlmMeta {
    pub protocol: AiApiProtocol,
    pub model: String,
    pub latency_ms: u64,
    pub thinking_depth: Option<AiThinkingDepth>,
    pub reasoning_content: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct OrientationFaces {
    bottom: FaceDir,
    top: FaceDir,
}

const ORIENTATIONS: [OrientationFaces; 6] = [
    OrientationFaces {
        bottom: FaceDir::Ny,
        top: FaceDir::Py,
    },
    OrientationFaces {
        bottom: FaceDir::Py,
        top: FaceDir::Ny,
    },
    OrientationFaces {
        bottom: FaceDir::Pz,
        top: FaceDir::Nz,
    },
    OrientationFaces {
        bottom: FaceDir::Nz,
        top: FaceDir::Pz,
    },
    OrientationFaces {
        bottom: FaceDir::Px,
        top: FaceDir::Nx,
    },
    OrientationFaces {
        bottom: FaceDir::Nx,
        top: FaceDir::Px,
    },
];

const fn face_color_zh(face: FaceColor) -> &'static str {
    match face {
        FaceColor::U => "黄面",
        FaceColor::D => "白面",
        FaceColor::F => "绿面",
        FaceColor::B => "蓝面",
        FaceColor::R => "橙面",
        FaceColor::L => "红面",
    }
}

fn round1(val: f64) -> f64 {
    (val * 10.0).round() / 10.0
}

fn round2(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}

fn current_iso_utc() -> String {
    let Ok(dur) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return "1970-01-01T00:00:00Z".to_string();
    };
    let secs = dur.as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Civil date from Unix days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn get_center_colors(cubies: &[Cubie]) -> [FaceColor; 6] {
    let mut centers = [
        FaceColor::R,
        FaceColor::L,
        FaceColor::U,
        FaceColor::D,
        FaceColor::F,
        FaceColor::B,
    ];
    for cubie in cubies {
        let mut only_dir: Option<(usize, FaceColor)> = None;
        let mut count = 0usize;
        for dir in FaceDir::ALL {
            if let Some(col) = cubie.stickers[dir.index()] {
                count += 1;
                only_dir = Some((dir.index(), col));
            }
        }
        if count == 1 {
            if let Some((idx, col)) = only_dir {
                centers[idx] = col;
            }
        }
    }
    centers
}

struct OrientationProgress {
    cross_solved: bool,
    f2l_solved: bool,
    oll_solved: bool,
    bottom_color: FaceColor,
}

fn all_stickers_match_centers(cubie: &Cubie, centers: &[FaceColor; 6]) -> bool {
    FaceDir::ALL
        .into_iter()
        .all(|d| match cubie.stickers[d.index()] {
            Some(col) => col == centers[d.index()],
            None => true,
        })
}

fn inspect_orientation_progress(cubies: &[Cubie], orient: OrientationFaces) -> OrientationProgress {
    let centers = get_center_colors(cubies);
    let b_color = centers[orient.bottom.index()];
    let t_color = centers[orient.top.index()];

    let mut bottom_edges_ok = 0usize;
    let mut bottom_corners_ok = 0usize;
    let mut mid_edges_ok = 0usize;
    let mut top_stickers_ok = 0usize;

    for cubie in cubies {
        let sticker_count = cubie.stickers.iter().filter(|s| s.is_some()).count();
        let has_b = cubie.stickers[orient.bottom.index()].is_some();
        let has_t = cubie.stickers[orient.top.index()].is_some();

        if cubie.stickers[orient.top.index()] == Some(t_color) {
            top_stickers_ok += 1;
        }

        if sticker_count == 2 && has_b {
            let side_match = FaceDir::ALL
                .into_iter()
                .find(|&d| d != orient.bottom && cubie.stickers[d.index()].is_some());
            if let Some(side_dir) = side_match {
                if cubie.stickers[orient.bottom.index()] == Some(b_color)
                    && cubie.stickers[side_dir.index()] == Some(centers[side_dir.index()])
                {
                    bottom_edges_ok += 1;
                }
            }
        } else if sticker_count == 3 && has_b {
            if all_stickers_match_centers(cubie, &centers) {
                bottom_corners_ok += 1;
            }
        } else if sticker_count == 2
            && !has_b
            && !has_t
            && all_stickers_match_centers(cubie, &centers)
        {
            mid_edges_ok += 1;
        }
    }

    let cross_solved = bottom_edges_ok == 4;
    let f2l_solved = cross_solved && bottom_corners_ok == 4 && mid_edges_ok == 4;
    let oll_solved = f2l_solved && top_stickers_ok == 9;

    OrientationProgress {
        cross_solved,
        f2l_solved,
        oll_solved,
        bottom_color: b_color,
    }
}

fn split_base_and_quarter(token: &str) -> (&str, i8) {
    if let Some(base) = token.strip_suffix("2'") {
        (base, 2)
    } else if let Some(base) = token.strip_suffix('2') {
        (base, 2)
    } else if let Some(base) = token.strip_suffix('\'') {
        (base, -1)
    } else {
        (token, 1)
    }
}

fn is_rotation_base(base: &str) -> bool {
    matches!(base, "x" | "y" | "z")
}

/// Analyzes a move sequence for L2 backtrack reversals, unmerged same-face turns,
/// excessive AUF hesitation turns, and whole-cube rotations.
pub fn analyze_move_mistakes_and_rotations(moves: &[String]) -> MoveMistakeSummary {
    let mut summary = MoveMistakeSummary::default();

    for i in 0..moves.len() {
        let curr = &moves[i];
        let (curr_base, curr_q) = split_base_and_quarter(curr);

        if is_rotation_base(curr_base) {
            summary.rotation_count += 1;
        }

        if i > 0 {
            let prev = &moves[i - 1];
            let (prev_base, prev_q) = split_base_and_quarter(prev);
            if prev_base == curr_base && !is_rotation_base(curr_base) {
                if (prev_q + curr_q).rem_euclid(4) == 0 {
                    summary.backtrack_count += 1;
                    summary.error_details.push(format!(
                        "第 {}–{} 步出现回退撤销（{prev} → {curr}）",
                        i,
                        i + 1
                    ));
                } else {
                    summary.unmerged_same_face_count += 1;
                    summary.error_details.push(format!(
                        "第 {}–{} 步同面未合并（{prev} {curr}）",
                        i,
                        i + 1
                    ));
                }
            }
        }

        if i >= 2 {
            let (b0, _) = split_base_and_quarter(&moves[i - 2]);
            let (b1, _) = split_base_and_quarter(&moves[i - 1]);
            if b0 == "U" && b1 == "U" && curr_base == "U" {
                summary.excessive_auf_count += 1;
                summary.error_details.push(format!(
                    "第 {}–{} 步连续 3 次顶层找槽/AUF 试探（{} {} {}）",
                    i - 1,
                    i + 1,
                    moves[i - 2],
                    moves[i - 1],
                    curr
                ));
            }
        }
    }

    summary.total_error_count =
        summary.backtrack_count + summary.unmerged_same_face_count + summary.excessive_auf_count;
    summary
}

fn rate_phase(id: CfopPhaseId, share_pct: f64, move_count: usize, duration_ms: u64) -> PhaseRating {
    if move_count == 0 && duration_ms == 0 {
        return PhaseRating::Skipped;
    }
    match id {
        CfopPhaseId::Cross => {
            if share_pct <= 14.0 && move_count <= 8 {
                PhaseRating::Excellent
            } else if share_pct <= 19.0 && move_count <= 10 {
                PhaseRating::Good
            } else if share_pct <= 25.0 {
                PhaseRating::Slow
            } else {
                PhaseRating::Bottleneck
            }
        }
        CfopPhaseId::F2l => {
            if share_pct <= 48.0 && move_count <= 28 {
                PhaseRating::Excellent
            } else if share_pct <= 55.0 {
                PhaseRating::Good
            } else if share_pct <= 63.0 {
                PhaseRating::Slow
            } else {
                PhaseRating::Bottleneck
            }
        }
        CfopPhaseId::Oll => {
            if share_pct <= 17.0 {
                PhaseRating::Excellent
            } else if share_pct <= 22.0 {
                PhaseRating::Good
            } else if share_pct <= 28.0 {
                PhaseRating::Slow
            } else {
                PhaseRating::Bottleneck
            }
        }
        CfopPhaseId::Pll => {
            if share_pct <= 19.0 {
                PhaseRating::Excellent
            } else if share_pct <= 25.0 {
                PhaseRating::Good
            } else if share_pct <= 31.0 {
                PhaseRating::Slow
            } else {
                PhaseRating::Bottleneck
            }
        }
    }
}

fn expand_moves_tolerant(formula: &str) -> Vec<String> {
    let trimmed = formula.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    expand_moves_for_mode(trimmed, CubeMode::Cube3x3)
        .unwrap_or_else(|_| trimmed.split_whitespace().map(str::to_string).collect())
}

/// Deterministic 0ms local L1–L3 solve analyzer convenience entrypoint.
///
/// When `pause_threshold_ms == 0`, uses adaptive threshold `max(350, round(2.5 * avg_step_ms))`;
/// otherwise clamps `pause_threshold_ms` into `200..=1200`.
pub fn analyze_solve_local(
    scramble: &str,
    solution: &str,
    duration_ms: u64,
    pause_threshold_ms: u64,
) -> AiSolveAnalysisReport {
    let (pause_threshold_mode, custom_pause_threshold_ms) = if pause_threshold_ms == 0 {
        (PauseThresholdMode::Auto, None)
    } else {
        (PauseThresholdMode::Manual, Some(pause_threshold_ms))
    };

    analyze_solve_detailed(&SolveAnalysisInput {
        title: "本地复原分析".to_string(),
        scramble: scramble.to_string(),
        inspection: None,
        solution: solution.to_string(),
        total_duration_ms: duration_ms,
        move_timestamps_ms: None,
        pause_threshold_mode,
        custom_pause_threshold_ms,
    })
}

type PhaseSpec = (CfopPhaseId, usize, usize, [u8; 2]);

fn detect_cfop_boundaries(
    states: &[CubeState],
    total_moves: usize,
) -> (Option<FaceColor>, [PhaseSpec; 4]) {
    let mut best_cross_idx: Option<usize> = None;
    let mut best_f2l_idx: Option<usize> = None;
    let mut best_oll_idx: Option<usize> = None;
    let mut best_cross_color: Option<FaceColor> = None;
    let mut best_score: i32 = -1;

    for orient in ORIENTATIONS {
        let mut cross_idx: Option<usize> = None;
        let mut f2l_idx: Option<usize> = None;
        let mut oll_idx: Option<usize> = None;
        let mut b_color = FaceColor::D;

        for (idx, state) in states.iter().enumerate().skip(1) {
            let prog = inspect_orientation_progress(state.cubies(), orient);
            b_color = prog.bottom_color;
            if cross_idx.is_none() && prog.cross_solved {
                cross_idx = Some(idx);
            }
            if f2l_idx.is_none() && prog.f2l_solved {
                f2l_idx = Some(idx);
            }
            if oll_idx.is_none() && prog.oll_solved {
                oll_idx = Some(idx);
            }
        }

        let score = if f2l_idx.is_some() { 100 } else { 0 }
            + if oll_idx.is_some() { 40 } else { 0 }
            + if cross_idx.is_some() { 30 } else { 0 }
            + if orient.bottom == FaceDir::Ny { 5 } else { 0 };

        if score > best_score {
            best_score = score;
            best_cross_idx = cross_idx;
            best_f2l_idx = f2l_idx;
            best_oll_idx = oll_idx;
            best_cross_color = Some(b_color);
        }
    }

    let (cross_end, f2l_end, oll_end) = if let Some(real_f2l) = best_f2l_idx {
        let cross_e = match best_cross_idx {
            Some(c) if c > 0 && c <= real_f2l => c,
            _ => real_f2l.min((total_moves as f64 * 0.16).round() as usize),
        };
        let oll_e = match best_oll_idx {
            Some(o) if o >= real_f2l => o,
            _ => total_moves,
        };
        (cross_e, real_f2l, oll_e)
    } else {
        let cross_e = total_moves.min((total_moves as f64 * 0.16).round() as usize);
        let f2l_e = total_moves.min(cross_e.max((total_moves as f64 * 0.68).round() as usize));
        let oll_e = total_moves.min(f2l_e.max((total_moves as f64 * 0.85).round() as usize));
        (cross_e, f2l_e, oll_e)
    };

    let specs = [
        (CfopPhaseId::Cross, 0, cross_end, [10, 14]),
        (CfopPhaseId::F2l, cross_end, f2l_end, [46, 52]),
        (CfopPhaseId::Oll, f2l_end, oll_end, [15, 19]),
        (CfopPhaseId::Pll, oll_end, total_moves, [18, 23]),
    ];
    (best_cross_color, specs)
}

fn build_l1_analysis(
    input: &SolveAnalysisInput,
    solution_moves: &[String],
    total_duration_ms: u64,
    detected_cross_color: Option<FaceColor>,
    phase_specs: [PhaseSpec; 4],
) -> (L1ProcessAnalysis, Vec<u64>) {
    let total_moves = solution_moves.len();
    let cross_end = phase_specs[0].2;
    let f2l_end = phase_specs[1].2;
    let oll_end = phase_specs[2].2;

    let phase_for_move = |idx: usize| -> CfopPhaseId {
        if idx < cross_end {
            CfopPhaseId::Cross
        } else if idx < f2l_end {
            CfopPhaseId::F2l
        } else if idx < oll_end {
            CfopPhaseId::Oll
        } else {
            CfopPhaseId::Pll
        }
    };

    let timestamps = input
        .move_timestamps_ms
        .as_deref()
        .filter(|ts| ts.len() == total_moves && total_moves > 0);

    let avg_step_ms = if total_moves > 0 {
        total_duration_ms as f64 / total_moves as f64
    } else {
        200.0
    };
    let effective_pause_threshold_ms =
        match (input.pause_threshold_mode, input.custom_pause_threshold_ms) {
            (PauseThresholdMode::Manual, Some(custom)) => custom.clamp(200, 1200),
            _ => ((avg_step_ms * 2.5).round() as u64).max(350),
        };

    let mut pause_events = Vec::new();
    let mut phase_pauses = [0u64; 4];
    let mut deltas = Vec::new();

    if let Some(ts) = timestamps {
        for i in 0..total_moves {
            let prev_t = if i == 0 { 0 } else { ts[i - 1] };
            let delta = ts[i].saturating_sub(prev_t);
            deltas.push(delta);
            if i > 0 && delta >= effective_pause_threshold_ms {
                let ph = phase_for_move(i);
                let ph_idx = match ph {
                    CfopPhaseId::Cross => 0,
                    CfopPhaseId::F2l => 1,
                    CfopPhaseId::Oll => 2,
                    CfopPhaseId::Pll => 3,
                };
                pause_events.push(PauseEvent {
                    move_index: i + 1,
                    phase: ph,
                    duration_ms: delta,
                    before_move: solution_moves[i - 1].clone(),
                    after_move: solution_moves[i].clone(),
                });
                phase_pauses[ph_idx] = phase_pauses[ph_idx].saturating_add(delta);
            }
        }
    }

    let total_pause_ms: u64 = pause_events.iter().map(|e| e.duration_ms).sum();
    let pause_share_percent = if total_duration_ms > 0 {
        round1((total_pause_ms as f64 / total_duration_ms as f64) * 100.0)
    } else {
        0.0
    };
    let longest_pause_ms = pause_events
        .iter()
        .map(|e| e.duration_ms)
        .max()
        .unwrap_or(0);

    let slice_duration_ms = |start: usize, end: usize| -> u64 {
        let count = end.saturating_sub(start);
        if count == 0 || total_moves == 0 {
            return 0;
        }
        if let Some(ts) = timestamps {
            let t_start = if start == 0 { 0 } else { ts[start - 1] };
            let t_end = ts[end - 1];
            t_end.saturating_sub(t_start)
        } else {
            ((count as f64 / total_moves as f64) * total_duration_ms as f64).round() as u64
        }
    };

    let mut phases = Vec::with_capacity(4);
    for (idx, (id, start, end, ideal)) in phase_specs.into_iter().enumerate() {
        let moves = solution_moves
            .get(start..end)
            .map(<[String]>::to_vec)
            .unwrap_or_default();
        let duration_ms = slice_duration_ms(start, end);
        let pause_ms = phase_pauses[idx];
        let share_percent = if total_duration_ms > 0 {
            round1((duration_ms as f64 / total_duration_ms as f64) * 100.0)
        } else {
            0.0
        };
        let tps = if duration_ms > 0 {
            round2(moves.len() as f64 / (duration_ms as f64 / 1000.0))
        } else {
            0.0
        };
        let rating = rate_phase(id, share_percent, moves.len(), duration_ms);

        let note = if rating == PhaseRating::Skipped {
            if id == CfopPhaseId::Pll {
                "触发跳 PLL（OLLCP / ZBLL 一步归位）".to_string()
            } else {
                "本阶段 0 步跳过".to_string()
            }
        } else if id == CfopPhaseId::F2l {
            if pause_ms > 0 {
                format!(
                    "F2L 耗时 {:.2}s（其中观察停顿 {:.2}s）",
                    duration_ms as f64 / 1000.0,
                    pause_ms as f64 / 1000.0
                )
            } else {
                format!(
                    "F2L 共 {} 步，耗时 {:.2}s（占比 {}%）",
                    moves.len(),
                    duration_ms as f64 / 1000.0,
                    share_percent
                )
            }
        } else {
            format!(
                "{} 步 · {:.2}s（{} TPS）",
                moves.len(),
                duration_ms as f64 / 1000.0,
                tps
            )
        };

        phases.push(CfopPhaseBreakdown {
            id,
            label: id.label_zh().to_string(),
            moves,
            move_count: end.saturating_sub(start),
            duration_ms,
            pause_ms,
            share_percent,
            tps,
            ideal_share_range: ideal,
            rating,
            note,
        });
    }

    let l1 = L1ProcessAnalysis {
        timing_source: if timestamps.is_some() {
            TimingSource::SmartCubeTimestamps
        } else {
            TimingSource::EstimatedByMoves
        },
        detected_cross_color,
        phases,
        effective_pause_threshold_ms,
        total_pause_ms,
        pause_share_percent,
        pause_count: pause_events.len(),
        longest_pause_ms,
        pause_events,
        llm_insight: None,
    };
    (l1, deltas)
}

fn build_l2_analysis(
    solution_moves: &[String],
    total_duration_ms: u64,
    overall_tps: f64,
    l1: &L1ProcessAnalysis,
    deltas: &[u64],
) -> L2ExecutionAnalysis {
    let total_moves = solution_moves.len();
    let mistakes = analyze_move_mistakes_and_rotations(solution_moves);
    let net_exec_ms = total_duration_ms.saturating_sub(l1.total_pause_ms).max(100);
    let execution_tps = if total_moves > 0 {
        round2(total_moves as f64 / (net_exec_ms as f64 / 1000.0))
    } else {
        0.0
    };

    let mut rhythm_penalty: i32 = 0;
    let mut tps_stability_label = if l1.timing_source == TimingSource::SmartCubeTimestamps {
        "节奏流畅".to_string()
    } else {
        "按步骤结构评估".to_string()
    };

    if deltas.len() >= 4 {
        let len_f = deltas.len() as f64;
        let mean = deltas.iter().map(|&d| d as f64).sum::<f64>() / len_f;
        let variance = deltas
            .iter()
            .map(|&d| {
                let diff = d as f64 - mean;
                diff * diff
            })
            .sum::<f64>()
            / len_f;
        let cv = if mean > 0.0 {
            variance.sqrt() / mean
        } else {
            0.0
        };
        if cv > 1.0 {
            rhythm_penalty = 18;
            tps_stability_label = "波动较大（停顿断层明显）".to_string();
        } else if cv > 0.65 {
            rhythm_penalty = 9;
            tps_stability_label = "中等波动（偶发观察卡顿）".to_string();
        } else {
            tps_stability_label = "连贯稳定（手速均匀）".to_string();
        }
    }

    let raw_fluency = 100_i32
        - (mistakes.backtrack_count as i32) * 12
        - (mistakes.unmerged_same_face_count as i32) * 6
        - (mistakes.excessive_auf_count as i32) * 8
        - ((mistakes.rotation_count as i32) - 3).max(0) * 4
        - (l1.pause_share_percent * 0.45).round() as i32
        - rhythm_penalty;
    let fluency_score = if total_moves == 0 {
        0
    } else {
        raw_fluency.clamp(20, 100) as u8
    };

    L2ExecutionAnalysis {
        fluency_score,
        overall_tps,
        execution_tps,
        tps_stability_label,
        rotation_count: mistakes.rotation_count,
        backtrack_count: mistakes.backtrack_count,
        unmerged_same_face_count: mistakes.unmerged_same_face_count,
        excessive_auf_count: mistakes.excessive_auf_count,
        total_error_count: mistakes.total_error_count,
        error_details: mistakes.error_details,
        llm_insight: None,
    }
}

fn build_l3_coaching(
    total_moves: usize,
    total_duration_ms: u64,
    l1: &L1ProcessAnalysis,
    l2: &L2ExecutionAnalysis,
) -> L3SummaryOptimization {
    let mut bottleneck_phase: Option<CfopPhaseId> = None;
    let mut worst_excess = f64::NEG_INFINITY;
    for ph in &l1.phases {
        if ph.rating == PhaseRating::Skipped {
            continue;
        }
        let excess = ph.share_percent - f64::from(ph.ideal_share_range[1]);
        if excess > worst_excess {
            worst_excess = excess;
            bottleneck_phase = Some(ph.id);
        }
    }

    let cross_phase = &l1.phases[0];
    let f2l_phase = &l1.phases[1];
    let oll_phase = &l1.phases[2];
    let pll_phase = &l1.phases[3];

    let mut optimization_tips = Vec::new();
    if let Some(longest_ev) = l1.pause_events.iter().max_by_key(|e| e.duration_ms) {
        optimization_tips.push(OptimizationSuggestion {
            id: "tip-l1-pauses".to_string(),
            phase: if f2l_phase.pause_ms >= cross_phase.pause_ms {
                SuggestionPhase::F2l
            } else {
                SuggestionPhase::General
            },
            title: format!(
                "L1 检测到 {} 次观察停顿（累计 {:.2}s，占 {}%）",
                l1.pause_count,
                l1.total_pause_ms as f64 / 1000.0,
                l1.pause_share_percent
            ),
            detail: format!(
                "最长停顿 {:.2}s（位于第 {} 步前）。降速 15% 练习预判下一组槽位，比盲目拉高爆发手速更能直接提速。",
                l1.longest_pause_ms as f64 / 1000.0,
                longest_ev.move_index
            ),
            impact: ImpactLevel::High,
        });
    }

    if f2l_phase.move_count > 0 && (f2l_phase.share_percent > 52.0 || f2l_phase.move_count > 28) {
        optimization_tips.push(OptimizationSuggestion {
            id: "tip-f2l-lookahead".to_string(),
            phase: SuggestionPhase::F2l,
            title: format!(
                "重点压缩 F2L 时长（{:.2}s · 占 {}%）",
                f2l_phase.duration_ms as f64 / 1000.0,
                f2l_phase.share_percent
            ),
            detail: format!(
                "F2L 消耗 {} 步。优先将前两组入至后槽（BL / BR）保留前方视野，并减少入槽前的试探性 U 转。",
                f2l_phase.move_count
            ),
            impact: ImpactLevel::High,
        });
    }

    if l2.total_error_count > 0 {
        let preview_errors = l2
            .error_details
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("；");
        optimization_tips.push(OptimizationSuggestion {
            id: "tip-l2-errors".to_string(),
            phase: SuggestionPhase::General,
            title: format!(
                "L2 检出 {} 次手法失误（回退 {} · 未合并 {} · 多余 AUF {}）",
                l2.total_error_count,
                l2.backtrack_count,
                l2.unmerged_same_face_count,
                l2.excessive_auf_count
            ),
            detail: format!(
                "{preview_errors}。建议放慢单步确认指法起点，消除“转错再转回”的无效消耗。"
            ),
            impact: ImpactLevel::High,
        });
    }

    if l2.rotation_count > 3 {
        optimization_tips.push(OptimizationSuggestion {
            id: "tip-l2-rotations".to_string(),
            phase: SuggestionPhase::F2l,
            title: format!("整体换手偏多（共 {} 次 x/y/z 旋转）", l2.rotation_count),
            detail:
                "过多整体翻面会打断手指节奏并增加重抓时间，建议练习左手槽位与后槽非换手入槽公式。"
                    .to_string(),
            impact: ImpactLevel::Medium,
        });
    }

    if cross_phase.move_count > 8 {
        optimization_tips.push(OptimizationSuggestion {
            id: "tip-cross-plan".to_string(),
            phase: SuggestionPhase::Cross,
            title: format!(
                "Cross 底十字步数可进一步精简（当前 {} 步）",
                cross_phase.move_count
            ),
            detail: "3×3 底十字理论上界为 8 步，可在观察期先在脑中模拟完整十字路线并顺带锁定第一组 F2L。"
                .to_string(),
            impact: ImpactLevel::Medium,
        });
    }

    if optimization_tips.is_empty() {
        optimization_tips.push(OptimizationSuggestion {
            id: "tip-balanced".to_string(),
            phase: SuggestionPhase::F2l,
            title: format!("手法连贯度 {}/100，整体节奏紧凑", l2.fluency_score),
            detail: "未检出明显回退失误，可尝试在最后一组 F2L 衔接控顶（Edge Control / ZBLS）冲刺更高上限。"
                .to_string(),
            impact: ImpactLevel::Low,
        });
    }

    let mut targeted_drills = Vec::new();
    if f2l_phase.share_percent >= 50.0
        || f2l_phase.pause_ms > 800
        || bottleneck_phase == Some(CfopPhaseId::F2l)
    {
        targeted_drills.push(TargetedDrillPlan {
            id: "drill-f2l-lookahead".to_string(),
            title: "F2L 零停顿慢转观察（Lookahead）专项".to_string(),
            target_module: "F2L".to_string(),
            reason: format!(
                "F2L 用时 {:.2}s（占比 {}%）",
                f2l_phase.duration_ms as f64 / 1000.0,
                f2l_phase.share_percent
            ),
            goal: "限定节拍 3–4 TPS 连续复原 15 把，在当前槽最后两步即锁定下一组角棱，力争 F2L 停顿占比压至 15% 以下。"
                .to_string(),
        });
    }

    if oll_phase.move_count > 10 || bottleneck_phase == Some(CfopPhaseId::Oll) {
        targeted_drills.push(TargetedDrillPlan {
            id: "drill-oll-speed".to_string(),
            title: "OLL 57 态瞬时识别与手法提速".to_string(),
            target_module: "OLL".to_string(),
            reason: format!(
                "OLL 阶段 {} 步 · {:.2}s",
                oll_phase.move_count,
                oll_phase.duration_ms as f64 / 1000.0
            ),
            goal: "在公式库 OLL 模块按形状分组盲抽，要求 0.4 秒内完成判断并零卡顿执行。"
                .to_string(),
        });
    }

    if pll_phase.move_count > 0
        && (pll_phase.share_percent >= 20.0 || bottleneck_phase == Some(CfopPhaseId::Pll))
    {
        targeted_drills.push(TargetedDrillPlan {
            id: "drill-pll-2sided".to_string(),
            title: "PLL 两面识别与零犹豫 AUF 衔接".to_string(),
            target_module: "PLL".to_string(),
            reason: format!(
                "PLL 阶段 {} 步 · {:.2}s",
                pll_phase.move_count,
                pll_phase.duration_ms as f64 / 1000.0
            ),
            goal: "重点训练仅看前右两面即判别 PLL 形态，避免转 U 观察四面产生停顿。".to_string(),
        });
    }

    if targeted_drills.is_empty() {
        targeted_drills.push(TargetedDrillPlan {
            id: "drill-f2l-slot".to_string(),
            title: "F2L 非标槽位与后槽无换手强化".to_string(),
            target_module: "F2L".to_string(),
            reason: format!(
                "当前手法连贯评分 {}/100，可进一步优化换手与步数效率",
                l2.fluency_score
            ),
            goal: "前往公式库 F2L「槽内还原 / 连体拆分」分组强化无 y 转入槽。".to_string(),
        });
    }

    let cross_color_str = l1.detected_cross_color.map_or("未知底面", face_color_zh);
    let bottleneck_suffix = bottleneck_phase
        .map(|ph| format!("。建议优先突破「{}」。", ph.label_zh()))
        .unwrap_or_else(|| "。".to_string());
    let pause_clause = if l1.pause_events.is_empty() {
        String::new()
    } else {
        format!(
            "，共出现 {} 次观察停顿（累计 {:.2}s）",
            l1.pause_count,
            l1.total_pause_ms as f64 / 1000.0
        )
    };

    let summary = if total_moves == 0 {
        "暂无可分析的还原步骤，请先模拟世界纪录或用智能魔方完成一次复原。".to_string()
    } else {
        format!(
            "本把共 {total_moves} 步、总耗时 {:.2}s（综合 {} TPS / 净手速 {} TPS，底十字为{cross_color_str}）。L1 拆解显示 F2L 耗时 {:.2}s（占比 {}%）{pause_clause}；L2 手法连贯度 {}/100、检出 {} 次操作失误与 {} 次整体换手{bottleneck_suffix}",
            total_duration_ms as f64 / 1000.0,
            l2.overall_tps,
            l2.execution_tps,
            f2l_phase.duration_ms as f64 / 1000.0,
            f2l_phase.share_percent,
            l2.fluency_score,
            l2.total_error_count,
            l2.rotation_count
        )
    };

    L3SummaryOptimization {
        bottleneck_phase,
        summary,
        alternative_solution: None,
        optimization_tips,
        targeted_drills,
    }
}

/// Full deterministic local L1–L3 solve analyzer supporting inspection moves and hardware move timestamps.
pub fn analyze_solve_detailed(input: &SolveAnalysisInput) -> AiSolveAnalysisReport {
    let scramble_moves = expand_moves_tolerant(&input.scramble);
    let inspection_moves = input
        .inspection
        .as_deref()
        .map(expand_moves_tolerant)
        .unwrap_or_default();
    let solution_moves = expand_moves_tolerant(&input.solution);

    let total_moves = solution_moves.len();
    let total_duration_ms = if total_moves == 0 {
        input.total_duration_ms
    } else {
        input.total_duration_ms.max(100)
    };
    let overall_tps = if total_moves > 0 && total_duration_ms > 0 {
        round2(total_moves as f64 / (total_duration_ms as f64 / 1000.0))
    } else {
        0.0
    };

    let mut cube = CubeState::solved(CubeMode::Cube3x3);
    for mv in &scramble_moves {
        let _ = cube.apply_move(mv);
    }
    for mv in &inspection_moves {
        let _ = cube.apply_move(mv);
    }

    let mut states = Vec::with_capacity(solution_moves.len() + 1);
    states.push(cube.clone());
    for mv in &solution_moves {
        let _ = cube.apply_move(mv);
        states.push(cube.clone());
    }
    let solved = cube.is_solved();

    let (detected_cross_color, phase_specs) = detect_cfop_boundaries(&states, total_moves);
    let (l1, deltas) = build_l1_analysis(
        input,
        &solution_moves,
        total_duration_ms,
        detected_cross_color,
        phase_specs,
    );
    let l2 = build_l2_analysis(
        &solution_moves,
        total_duration_ms,
        overall_tps,
        &l1,
        &deltas,
    );
    let l3 = build_l3_coaching(total_moves, total_duration_ms, &l1, &l2);
    let llm_prompt_payload = build_l1_l3_prompt_payload(input, &l1, &l2);

    AiSolveAnalysisReport {
        generated_at: current_iso_utc(),
        solve_title: input.title.clone(),
        total_duration_ms,
        total_moves,
        solved,
        l1,
        l2,
        l3,
        llm_meta: AiLlmMeta {
            used_external_llm: false,
            provider_label: "本地 L1–L3 离线精准引擎".to_string(),
            protocol: None,
            model: None,
            thinking_depth: None,
            latency_ms: None,
            cached: None,
            reasoning_content: None,
            fallback_reason: None,
        },
        llm_prompt_payload,
    }
}

/// Formats deterministic L1/L2 telemetry into a structured user prompt payload for an external LLM.
pub fn build_l1_l3_prompt_payload(
    input: &SolveAnalysisInput,
    l1: &L1ProcessAnalysis,
    l2: &L2ExecutionAnalysis,
) -> String {
    let phase_lines = l1
        .phases
        .iter()
        .map(|p| {
            format!(
                "- {}: {:.2}s ({}%), {}步, {} TPS, 停顿 {:.2}s, 公式=[{}]",
                p.label,
                p.duration_ms as f64 / 1000.0,
                p.share_percent,
                p.move_count,
                p.tps,
                p.pause_ms as f64 / 1000.0,
                p.moves.join(" ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let pause_lines = if !l1.pause_events.is_empty() {
        l1.pause_events
            .iter()
            .take(8)
            .map(|e| {
                format!(
                    "第{}步({}): {}ms ({} -> {})",
                    e.move_index,
                    e.phase.as_upper(),
                    e.duration_ms,
                    e.before_move,
                    e.after_move
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    } else if l1.timing_source == TimingSource::EstimatedByMoves {
        "无逐动硬件时间戳（为静态公式/世界纪录估算）".to_string()
    } else {
        "无超过阈值的明显停顿".to_string()
    };

    let move_count = expand_moves_tolerant(&input.solution).len();
    let total_duration_ms = if move_count == 0 {
        input.total_duration_ms
    } else {
        input.total_duration_ms.max(100)
    };
    let mut lines = vec![
        format!("复原标题: {}", input.title),
        format!("打乱公式: {}", input.scramble),
    ];
    if let Some(insp) = input.inspection.as_deref().filter(|s| !s.trim().is_empty()) {
        lines.push(format!("观察旋转: {insp}"));
    }
    lines.push(format!("还原步骤: {}", input.solution));
    lines.push(format!(
        "总耗时: {:.2}s | 总步数: {move_count} STM",
        total_duration_ms as f64 / 1000.0
    ));
    lines.push(String::new());
    lines.push("[L1 本地精准测算 - 还原过程与停顿观察]".to_string());
    lines.push(phase_lines);
    lines.push(format!(
        "停顿判定阈值: {}ms | 停顿总次数: {} | 累计停顿: {:.2}s ({}%) | 最长停顿: {:.2}s",
        l1.effective_pause_threshold_ms,
        l1.pause_count,
        l1.total_pause_ms as f64 / 1000.0,
        l1.pause_share_percent,
        l1.longest_pause_ms as f64 / 1000.0
    ));
    lines.push(format!("停顿明细: {pause_lines}"));
    lines.push(String::new());
    lines.push("[L2 本地精准测算 - 手法连贯性与错误次数]".to_string());
    lines.push(format!(
        "连贯评分: {}/100 | 综合TPS: {} | 净手速TPS: {} | 节奏评价: {}",
        l2.fluency_score, l2.overall_tps, l2.execution_tps, l2.tps_stability_label
    ));
    lines.push(format!(
        "整体换手(x/y/z): {}次 | 错误总数: {}次 (回退撤销={}, 未合并同面={}, 连续顶层试探={})",
        l2.rotation_count,
        l2.total_error_count,
        l2.backtrack_count,
        l2.unmerged_same_face_count,
        l2.excessive_auf_count
    ));
    if l2.error_details.is_empty() {
        lines.push("失误明细: 无明显回退失误".to_string());
    } else {
        let preview = l2
            .error_details
            .iter()
            .take(6)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ");
        lines.push(format!("失误明细: {preview}"));
    }

    lines.join("\n")
}

/// Builds the localized L1–L3 AI speedcubing coach system prompt.
pub fn build_l1_l3_system_prompt(locale: AppLocale) -> String {
    match locale {
        AppLocale::EnUs => {
            "You are a concise WCA 3x3 speedcubing coach. Given exact 3D-computed L1 (phases & pauses) and L2 (fluency & mistakes) telemetry, reply in English with crisp, high-density coaching (1–2 short sentences per field to minimize latency).\n\
Never alter the provided move counts, timings, or mistake counts.\n\
Output ONLY valid compact JSON (no markdown fences or extra text):\n\
{\"l1Insight\":\"1-2 crisp sentences on F2L share & pause spots\",\"l2Insight\":\"1-2 crisp sentences on TPS gap, rotations & mistakes\",\"l3Summary\":\"2-3 crisp sentences on top speed bottleneck\",\"alternativeSolution\":{\"phaseLabel\":\"e.g. F2L Slot 4\",\"originalMoves\":\"short segment\",\"suggestedMoves\":\"cleaner alg\",\"explanation\":\"1 short sentence why better\"},\"optimizationTips\":[{\"phase\":\"f2l\",\"title\":\"short title\",\"detail\":\"1 actionable sentence\",\"impact\":\"high\"}],\"targetedDrills\":[{\"title\":\"drill name\",\"targetModule\":\"F2L\",\"reason\":\"short reason\",\"goal\":\"quantified drill target\"}]}\n\
Keep optimizationTips to 2–3 items and targetedDrills to 1–2 items. targetModule must be one of \"F2L\"|\"OLL\"|\"PLL\"|\"层先法\"|\"桥式 (Roux)\"; phase must be \"cross\"|\"f2l\"|\"oll\"|\"pll\"|\"general\".".to_string()
        }
        AppLocale::ZhCn => {
            "你是专业 WCA 三阶速拧教练。基于已精确测算的 L1（阶段与停顿）和 L2（手法连贯与失误）硬数据，用极简高密度中文输出复盘（每段 1–2 句直击痛点，勿废话以加快响应）。\n\
严禁篡改步数、毫秒数与错误数。严格仅输出合法紧凑 JSON（不要多余文字）：\n\
{\"l1Insight\":\"1-2句点评F2L占比与停顿\",\"l2Insight\":\"1-2句点评净手速差距、换手与失误\",\"l3Summary\":\"2-3句总结最优先提速抓手\",\"alternativeSolution\":{\"phaseLabel\":\"如F2L某段\",\"originalMoves\":\"原片段\",\"suggestedMoves\":\"更顺手改法\",\"explanation\":\"1句说明优势\"},\"optimizationTips\":[{\"phase\":\"f2l\",\"title\":\"短标题\",\"detail\":\"1句可执行建议\",\"impact\":\"high\"}],\"targetedDrills\":[{\"title\":\"专项训练名\",\"targetModule\":\"F2L\",\"reason\":\"原因\",\"goal\":\"可量化目标\"}]}\n\
optimizationTips 精简至 2–3 条，targetedDrills 精简至 1–2 条。targetModule 仅限 \"F2L\"|\"OLL\"|\"PLL\"|\"层先法\"|\"桥式 (Roux)\"，phase 仅限 \"cross\"|\"f2l\"|\"oll\"|\"pll\"|\"general\".".to_string()
        }
    }
}

fn extract_json_string_field(raw_stream: &str, key: &str) -> Option<String> {
    let marker = format!("\"{key}\"");
    let key_idx = raw_stream.find(&marker)?;
    let after_key = &raw_stream[key_idx + marker.len()..];
    let colon_idx = after_key.find(':')?;
    if !after_key[..colon_idx].trim().is_empty() {
        return None;
    }
    let after_colon = after_key[colon_idx + 1..].trim_start();
    let content = after_colon.strip_prefix('"')?;

    let mut out = String::new();
    let mut escaped = false;
    for ch in content.chars() {
        if escaped {
            match ch {
                'n' => out.push('\n'),
                't' => out.push(' '),
                other => out.push(other),
            }
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            break;
        }
        out.push(ch);
    }

    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Extracts human-readable partial prose from a streaming LLM JSON response.
pub fn extract_streaming_coaching_preview(raw_stream: &str) -> StreamingCoachingPreview {
    let l1 = extract_json_string_field(raw_stream, "l1Insight");
    let l2 = extract_json_string_field(raw_stream, "l2Insight");
    let l3 = extract_json_string_field(raw_stream, "l3Summary");

    if l1.is_some() || l2.is_some() || l3.is_some() {
        return StreamingCoachingPreview {
            l1,
            l2,
            l3,
            raw_fallback: None,
        };
    }

    let trimmed = raw_stream.trim();
    let stripped = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```JSON"))
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed)
        .trim();

    if !stripped.is_empty() && !stripped.starts_with('{') {
        StreamingCoachingPreview {
            raw_fallback: Some(stripped.to_string()),
            ..Default::default()
        }
    } else {
        StreamingCoachingPreview::default()
    }
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Merges external LLM structured JSON output (or plain-text fallback) into a deterministic
/// local report without altering exact L1/L2 numeric telemetry.
pub fn merge_external_llm_into_report(
    base_report: &AiSolveAnalysisReport,
    raw_llm_content: &str,
    meta: ExternalLlmMeta,
) -> AiSolveAnalysisReport {
    let mut next = base_report.clone();
    next.llm_meta = AiLlmMeta {
        used_external_llm: true,
        provider_label: meta.model.clone(),
        protocol: Some(meta.protocol),
        model: Some(meta.model),
        thinking_depth: meta.thinking_depth,
        latency_ms: Some(meta.latency_ms),
        cached: None,
        reasoning_content: meta.reasoning_content,
        fallback_reason: None,
    };

    let trimmed = raw_llm_content.trim();
    let parsed_obj = trimmed
        .find('{')
        .zip(trimmed.rfind('}'))
        .filter(|(start, end)| start < end)
        .and_then(|(start, end)| serde_json::from_str::<Value>(&trimmed[start..=end]).ok())
        .and_then(|v| v.as_object().cloned());

    let Some(obj) = parsed_obj else {
        if !trimmed.is_empty() {
            next.l3.summary = trimmed.chars().take(1800).collect();
        }
        return next;
    };

    if let Some(insight) = non_empty_str(obj.get("l1Insight")) {
        next.l1.llm_insight = Some(insight);
    }
    if let Some(insight) = non_empty_str(obj.get("l2Insight")) {
        next.l2.llm_insight = Some(insight);
    }
    if let Some(summary) = non_empty_str(obj.get("l3Summary")) {
        next.l3.summary = summary;
    }

    if let Some(alt) = obj.get("alternativeSolution").and_then(Value::as_object) {
        if let (Some(suggested_moves), Some(explanation)) = (
            non_empty_str(alt.get("suggestedMoves")),
            non_empty_str(alt.get("explanation")),
        ) {
            next.l3.alternative_solution = Some(AlternativeSolutionNote {
                phase_label: non_empty_str(alt.get("phaseLabel"))
                    .unwrap_or_else(|| "关键阶段".to_string()),
                original_moves: non_empty_str(alt.get("originalMoves")).unwrap_or_default(),
                suggested_moves,
                explanation,
            });
        }
    }

    if let Some(tips_arr) = obj.get("optimizationTips").and_then(Value::as_array) {
        let mut mapped_tips = Vec::new();
        for (idx, item) in tips_arr.iter().take(5).enumerate() {
            let Some(rec) = item.as_object() else {
                continue;
            };
            let (Some(title), Some(detail)) = (
                non_empty_str(rec.get("title")),
                non_empty_str(rec.get("detail")),
            ) else {
                continue;
            };
            let phase = match rec.get("phase").and_then(Value::as_str) {
                Some("cross") => SuggestionPhase::Cross,
                Some("f2l") => SuggestionPhase::F2l,
                Some("oll") => SuggestionPhase::Oll,
                Some("pll") => SuggestionPhase::Pll,
                _ => SuggestionPhase::General,
            };
            let impact = match rec.get("impact").and_then(Value::as_str) {
                Some("high") => ImpactLevel::High,
                Some("low") => ImpactLevel::Low,
                _ => ImpactLevel::Medium,
            };
            mapped_tips.push(OptimizationSuggestion {
                id: format!("llm-tip-{idx}"),
                phase,
                title,
                detail,
                impact,
            });
        }
        if !mapped_tips.is_empty() {
            next.l3.optimization_tips = mapped_tips;
        }
    }

    if let Some(drills_arr) = obj.get("targetedDrills").and_then(Value::as_array) {
        let mut mapped_drills = Vec::new();
        for (idx, item) in drills_arr.iter().take(4).enumerate() {
            let Some(rec) = item.as_object() else {
                continue;
            };
            let (Some(title), Some(goal)) = (
                non_empty_str(rec.get("title")),
                non_empty_str(rec.get("goal")),
            ) else {
                continue;
            };
            let target_module = match rec.get("targetModule").and_then(Value::as_str) {
                Some(m @ ("F2L" | "OLL" | "PLL" | "层先法" | "桥式 (Roux)")) => m.to_string(),
                _ => "F2L".to_string(),
            };
            let reason = non_empty_str(rec.get("reason"))
                .unwrap_or_else(|| "AI 综合 L1–L2 数据推荐".to_string());
            mapped_drills.push(TargetedDrillPlan {
                id: format!("llm-drill-{idx}"),
                title,
                target_module,
                reason,
                goal,
            });
        }
        if !mapped_drills.is_empty() {
            next.l3.targeted_drills = mapped_drills;
        }
    }

    next
}

/// Exports an L1–L3 solve analysis report to clean Markdown for sharing or study notes.
pub fn format_analysis_report_to_markdown(report: &AiSolveAnalysisReport) -> String {
    let model_name = report
        .llm_meta
        .model
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&report.llm_meta.provider_label);
    let depth_suffix = report
        .llm_meta
        .thinking_depth
        .map(|d| format!("（思考深度：{}）", d.as_str()))
        .unwrap_or_default();

    let mut lines = vec![
        "# 素魔 AI 复原复盘报告（L1–L3）".to_string(),
        format!("- **复原标题**：{}", report.solve_title),
        format!(
            "- **总耗时 / 总步数**：{:.2}s / {} STM",
            report.total_duration_ms as f64 / 1000.0,
            report.total_moves
        ),
        format!("- **分析模型**：{model_name}{depth_suffix}"),
        "## L1 · 还原过程与停顿观察".to_string(),
    ];

    for phase in &report.l1.phases {
        lines.push(format!(
            "- **{}**：{:.2}s（{}%）· {} 步 · {} TPS",
            phase.label,
            phase.duration_ms as f64 / 1000.0,
            phase.share_percent,
            phase.move_count,
            phase.tps
        ));
    }
    lines.push(format!(
        "- **观察停顿**：共 {} 次，累计 {:.2}s（占比 {}%），最长 {:.2}s",
        report.l1.pause_count,
        report.l1.total_pause_ms as f64 / 1000.0,
        report.l1.pause_share_percent,
        report.l1.longest_pause_ms as f64 / 1000.0
    ));
    if let Some(insight) = &report.l1.llm_insight {
        lines.push(format!("\n> **AI L1 点评**：{insight}"));
    }

    lines.push("## L2 · 手法连贯性与错误次数".to_string());
    lines.push(format!(
        "- **连贯评分**：{}/100（{}）",
        report.l2.fluency_score, report.l2.tps_stability_label
    ));
    lines.push(format!(
        "- **净手速 / 综合手速**：{} / {} TPS",
        report.l2.execution_tps, report.l2.overall_tps
    ));
    lines.push(format!(
        "- **错误次数**：{} 次（回退 {} / 未合并 {} / 连续 AUF {}）· 整体换手 {} 次",
        report.l2.total_error_count,
        report.l2.backtrack_count,
        report.l2.unmerged_same_face_count,
        report.l2.excessive_auf_count,
        report.l2.rotation_count
    ));
    if let Some(insight) = &report.l2.llm_insight {
        lines.push(format!("\n> **AI L2 点评**：{insight}"));
    }

    lines.push("## L3 · 教练总结与优化建议".to_string());
    lines.push(report.l3.summary.clone());
    if let Some(alt) = &report.l3.alternative_solution {
        lines.push(format!(
            "\n### 替代优化解法（{}）\n- 原步骤：`{}`\n- 建议改法：`{}`\n- 说明：{}",
            alt.phase_label, alt.original_moves, alt.suggested_moves, alt.explanation
        ));
    }
    lines.push("### 优化要点".to_string());
    for tip in &report.l3.optimization_tips {
        lines.push(format!("- **{}**：{}", tip.title, tip.detail));
    }
    lines.push("### 针对性练习".to_string());
    for drill in &report.l3.targeted_drills {
        lines.push(format!(
            "- **{}**（{}）：{} → {}",
            drill.title, drill.target_module, drill.reason, drill.goal
        ));
    }

    lines.join("\n")
}
