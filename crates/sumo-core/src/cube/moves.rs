//! Move notation tables, canonical normalization, and NxN formula validation.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use thiserror::Error;

use crate::domain::CubeMode;

const SUFFIXES: [&str; 4] = ["", "'", "2", "2'"];

const BASES_2X2: [&str; 9] = ["R", "L", "U", "D", "F", "B", "x", "y", "z"];

const BASES_3X3: [&str; 18] = [
    "R", "L", "U", "D", "F", "B", "r", "l", "u", "d", "f", "b", "M", "E", "S", "x", "y", "z",
];

const BASES_4X4: [&str; 30] = [
    "R", "L", "U", "D", "F", "B", "Rw", "Lw", "Uw", "Dw", "Fw", "Bw", "MR", "ML", "MU", "MD", "MF",
    "MB", "M", "E", "S", "3Rw", "3Lw", "3Uw", "3Dw", "3Fw", "3Bw", "x", "y", "z",
];

const ALIAS_BASES_4X4: [(&str, &str); 6] = [
    ("2R", "MR"),
    ("2L", "ML"),
    ("2U", "MU"),
    ("2D", "MD"),
    ("2F", "MF"),
    ("2B", "MB"),
];

const MODE_LETTERS_2X2: [&str; 36] = build_const_letters_2x2();
const MODE_LETTERS_3X3: [&str; 72] = build_const_letters_3x3();
const MODE_LETTERS_4X4: [&str; 120] = build_const_letters_4x4();

const fn build_const_letters_2x2() -> [&'static str; 36] {
    [
        "R", "R'", "R2", "R2'", "L", "L'", "L2", "L2'", "U", "U'", "U2", "U2'", "D", "D'", "D2",
        "D2'", "F", "F'", "F2", "F2'", "B", "B'", "B2", "B2'", "x", "x'", "x2", "x2'", "y", "y'",
        "y2", "y2'", "z", "z'", "z2", "z2'",
    ]
}

const fn build_const_letters_3x3() -> [&'static str; 72] {
    [
        "R", "R'", "R2", "R2'", "L", "L'", "L2", "L2'", "U", "U'", "U2", "U2'", "D", "D'", "D2",
        "D2'", "F", "F'", "F2", "F2'", "B", "B'", "B2", "B2'", "r", "r'", "r2", "r2'", "l", "l'",
        "l2", "l2'", "u", "u'", "u2", "u2'", "d", "d'", "d2", "d2'", "f", "f'", "f2", "f2'", "b",
        "b'", "b2", "b2'", "M", "M'", "M2", "M2'", "E", "E'", "E2", "E2'", "S", "S'", "S2", "S2'",
        "x", "x'", "x2", "x2'", "y", "y'", "y2", "y2'", "z", "z'", "z2", "z2'",
    ]
}

const fn build_const_letters_4x4() -> [&'static str; 120] {
    [
        "R", "R'", "R2", "R2'", "L", "L'", "L2", "L2'", "U", "U'", "U2", "U2'", "D", "D'", "D2",
        "D2'", "F", "F'", "F2", "F2'", "B", "B'", "B2", "B2'", "Rw", "Rw'", "Rw2", "Rw2'", "Lw",
        "Lw'", "Lw2", "Lw2'", "Uw", "Uw'", "Uw2", "Uw2'", "Dw", "Dw'", "Dw2", "Dw2'", "Fw", "Fw'",
        "Fw2", "Fw2'", "Bw", "Bw'", "Bw2", "Bw2'", "MR", "MR'", "MR2", "MR2'", "ML", "ML'", "ML2",
        "ML2'", "MU", "MU'", "MU2", "MU2'", "MD", "MD'", "MD2", "MD2'", "MF", "MF'", "MF2", "MF2'",
        "MB", "MB'", "MB2", "MB2'", "M", "M'", "M2", "M2'", "E", "E'", "E2", "E2'", "S", "S'",
        "S2", "S2'", "3Rw", "3Rw'", "3Rw2", "3Rw2'", "3Lw", "3Lw'", "3Lw2", "3Lw2'", "3Uw", "3Uw'",
        "3Uw2", "3Uw2'", "3Dw", "3Dw'", "3Dw2", "3Dw2'", "3Fw", "3Fw'", "3Fw2", "3Fw2'", "3Bw",
        "3Bw'", "3Bw2", "3Bw2'", "x", "x'", "x2", "x2'", "y", "y'", "y2", "y2'", "z", "z'", "z2",
        "z2'",
    ]
}

/// Returns all canonical move notation tokens supported by the given cube mode.
pub fn mode_letters(mode: CubeMode) -> &'static [&'static str] {
    match mode {
        CubeMode::Cube2x2 => &MODE_LETTERS_2X2,
        CubeMode::Cube3x3 => &MODE_LETTERS_3X3,
        CubeMode::Cube4x4 => &MODE_LETTERS_4X4,
    }
}

/// Result returned when an algorithm string passes syntax and move-set validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedFormula {
    pub formatted: String,
    pub tokens: Vec<String>,
}

/// Errors produced when validating or transforming cube formulas.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FormulaError {
    #[error("公式不能为空")]
    Empty,
    #[error("公式中存在未匹配的右括号 \")\"")]
    UnmatchedRightParen,
    #[error("公式中存在未闭合的左括号 \"(\"")]
    UnclosedLeftParen,
    #[error("数字 \"{count}\" 只能跟在合法动作或右括号之后")]
    DanglingRepeatCount { count: String },
    #[error("公式片段 \"{chunk}\" 存在连续数字边界歧义，请用空格分隔（例如 U2 3Fw）")]
    MultiDigitAmbiguity { chunk: String },
    #[error("公式片段 \"{chunk}\" 存在数字边界歧义（可解析为 {examples}），请用空格分隔")]
    DigitBoundaryAmbiguity { chunk: String, examples: String },
    #[error("不支持的公式字符或动作：\"{snippet}\"（当前模式：{mode}）")]
    UnsupportedToken { snippet: String, mode: CubeMode },
    #[error("公式必须包含至少一个合法转动动作")]
    NoMoves,
    #[error("括号重复次数 \"{count}\" 过大，超过安全上限")]
    RepeatCountTooLarge { count: String },
}

struct ModeTables {
    allowed: HashSet<String>,
    sorted_candidates: Vec<String>,
    aliases: HashMap<String, String>,
    lowercase_slice_prefix: bool,
}

static TABLES_2X2: OnceLock<ModeTables> = OnceLock::new();
static TABLES_3X3: OnceLock<ModeTables> = OnceLock::new();
static TABLES_4X4: OnceLock<ModeTables> = OnceLock::new();

fn build_mode_tables(mode: CubeMode) -> ModeTables {
    let bases: &[&str] = match mode {
        CubeMode::Cube2x2 => &BASES_2X2,
        CubeMode::Cube3x3 => &BASES_3X3,
        CubeMode::Cube4x4 => &BASES_4X4,
    };

    let mut allowed = HashSet::new();
    let mut legacy = HashSet::new();
    let mut aliases = HashMap::new();

    for base in bases {
        for suffix in SUFFIXES {
            let token = format!("{base}{suffix}");
            if suffix == "2'" {
                legacy.insert(format!("{base}'2"));
            }
            allowed.insert(token);
        }
    }

    if mode == CubeMode::Cube4x4 {
        for (alias_base, canonical_base) in ALIAS_BASES_4X4 {
            for suffix in SUFFIXES {
                let alias = format!("{alias_base}{suffix}");
                let canonical = format!("{canonical_base}{suffix}");
                if suffix == "2'" {
                    legacy.insert(format!("{alias_base}'2"));
                }
                allowed.insert(alias.clone());
                aliases.insert(alias, canonical);
            }
        }
    }

    let lowercase_slice_prefix = matches!(mode, CubeMode::Cube3x3 | CubeMode::Cube4x4);
    let mut candidates_set: HashSet<String> = allowed.union(&legacy).cloned().collect();

    if lowercase_slice_prefix {
        let base_tokens: Vec<String> = candidates_set.iter().cloned().collect();
        for (lower, upper) in [('m', 'M'), ('e', 'E'), ('s', 'S')] {
            for token in &base_tokens {
                if let Some(rest) = token.strip_prefix(upper) {
                    candidates_set.insert(format!("{lower}{rest}"));
                }
            }
        }
    }

    let mut sorted_candidates: Vec<String> = candidates_set.into_iter().collect();
    sorted_candidates.sort_by(|a, b| (Reverse(a.len()), a).cmp(&(Reverse(b.len()), b)));

    ModeTables {
        allowed,
        sorted_candidates,
        aliases,
        lowercase_slice_prefix,
    }
}

fn tables_for(mode: CubeMode) -> &'static ModeTables {
    match mode {
        CubeMode::Cube2x2 => TABLES_2X2.get_or_init(|| build_mode_tables(CubeMode::Cube2x2)),
        CubeMode::Cube3x3 => TABLES_3X3.get_or_init(|| build_mode_tables(CubeMode::Cube3x3)),
        CubeMode::Cube4x4 => TABLES_4X4.get_or_init(|| build_mode_tables(CubeMode::Cube4x4)),
    }
}

/// Normalizes legacy prime-2 notation (e.g., `R'2 -> R2'`, `Rw'2 -> Rw2'`, `3Rw'2 -> 3Rw2'`).
pub fn normalize_token(token: &str) -> String {
    let sanitized: String = token
        .trim()
        .chars()
        .map(|ch| match ch {
            '’' | '‘' | '`' => '\'',
            other => other,
        })
        .collect();
    if let Some(prefix) = sanitized.strip_suffix("'2") {
        if !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return format!("{prefix}2'");
        }
    }
    sanitized
}

/// Resolves mode-specific aliases (e.g., 4x4 `2R -> MR`, `2R2 -> MR2`) into canonical moves.
pub fn resolve_canonical_move(token: &str, mode: CubeMode) -> String {
    let tables = tables_for(mode);
    let normalized = normalize_candidate(token, tables);
    tables
        .aliases
        .get(&normalized)
        .cloned()
        .unwrap_or(normalized)
}

fn normalize_candidate(raw: &str, tables: &ModeTables) -> String {
    let trimmed = raw.trim();
    if tables.lowercase_slice_prefix {
        let mut chars = trimmed.chars();
        if let Some(first) = chars.next() {
            let mapped = match first {
                'm' => Some('M'),
                'e' => Some('E'),
                's' => Some('S'),
                _ => None,
            };
            if let Some(upper) = mapped {
                let mut rebuilt = String::with_capacity(trimmed.len());
                rebuilt.push(upper);
                rebuilt.push_str(chars.as_str());
                return normalize_token(&rebuilt);
            }
        }
    }
    normalize_token(trimmed)
}

/// Returns `true` when `token` (after normalization) is a valid single move for `mode`.
pub fn is_valid_move_token(token: &str, mode: CubeMode) -> bool {
    let tables = tables_for(mode);
    let norm = normalize_candidate(token, tables);
    tables.allowed.contains(&norm)
}

pub(crate) fn is_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn has_multi_digit_boundary(chunk: &str) -> bool {
    let bytes = chunk.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphabetic() || b == b'\'' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j - (i + 1) >= 2 && j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Detects spaceless digit-boundary ambiguity in 4x4 mode (e.g., `U2R`, `U23Fw`, `R'2L`).
fn detect_digit_boundary_ambiguity(
    chunk: &str,
    mode: CubeMode,
    tables: &ModeTables,
) -> Result<(), FormulaError> {
    if mode != CubeMode::Cube4x4 {
        return Ok(());
    }

    if has_multi_digit_boundary(chunk) {
        return Err(FormulaError::MultiDigitAmbiguity {
            chunk: chunk.to_string(),
        });
    }

    let len = chunk.len();
    let mut ways: Vec<Vec<Vec<String>>> = vec![Vec::new(); len + 1];
    ways[0].push(Vec::new());

    for i in 0..len {
        if ways[i].is_empty() || !chunk.is_char_boundary(i) {
            continue;
        }
        let rest = &chunk[i..];
        for cand in &tables.sorted_candidates {
            if rest.starts_with(cand.as_str()) {
                let next_idx = i + cand.len();
                let norm = normalize_candidate(cand, tables);
                let existing_prefixes = ways[i].clone();
                for prefix in existing_prefixes {
                    if ways[next_idx].len() >= 4 {
                        break;
                    }
                    let mut next_seq = prefix;
                    next_seq.push(norm.clone());
                    if !ways[next_idx].contains(&next_seq) {
                        ways[next_idx].push(next_seq);
                    }
                }
            }
        }
    }

    let mut unique_examples = Vec::new();
    for seq in &ways[len] {
        let joined = seq.join(" ");
        if !unique_examples.contains(&joined) {
            unique_examples.push(joined);
        }
    }

    if unique_examples.len() > 1 {
        let examples = unique_examples
            .into_iter()
            .take(2)
            .collect::<Vec<_>>()
            .join(" 或 ");
        return Err(FormulaError::DigitBoundaryAmbiguity {
            chunk: chunk.to_string(),
            examples,
        });
    }

    Ok(())
}

fn tokenize_spaceless_segment(
    segment: &str,
    mode: CubeMode,
    tables: &ModeTables,
) -> Result<Vec<String>, FormulaError> {
    detect_digit_boundary_ambiguity(segment, mode, tables)?;

    let mut tokens = Vec::new();
    let mut i = 0;

    while i < segment.len() {
        let rest = &segment[i..];
        let matched = tables
            .sorted_candidates
            .iter()
            .find(|cand| rest.starts_with(cand.as_str()));

        if let Some(cand) = matched {
            tokens.push(normalize_candidate(cand, tables));
            i += cand.len();
        } else {
            let snippet: String = rest.chars().take(4).collect();
            return Err(FormulaError::UnsupportedToken { snippet, mode });
        }
    }

    Ok(tokens)
}

struct RawPart {
    text: String,
    preceded_by_space: bool,
}

fn split_raw_parts(input: &str) -> Vec<RawPart> {
    let mut parts = Vec::new();
    let mut buf = String::new();
    let mut saw_space = false;
    let mut buf_preceded_by_space = false;

    for ch in input.chars() {
        if ch.is_whitespace() {
            if !buf.is_empty() {
                parts.push(RawPart {
                    text: std::mem::take(&mut buf),
                    preceded_by_space: buf_preceded_by_space,
                });
            }
            saw_space = true;
        } else if ch == '(' || ch == ')' {
            if !buf.is_empty() {
                parts.push(RawPart {
                    text: std::mem::take(&mut buf),
                    preceded_by_space: buf_preceded_by_space,
                });
            }
            parts.push(RawPart {
                text: ch.to_string(),
                preceded_by_space: saw_space,
            });
            saw_space = false;
        } else {
            if buf.is_empty() {
                buf_preceded_by_space = saw_space;
            }
            buf.push(ch);
            saw_space = false;
        }
    }

    if !buf.is_empty() {
        parts.push(RawPart {
            text: buf,
            preceded_by_space: buf_preceded_by_space,
        });
    }

    parts
}

fn split_leading_digits(s: &str) -> Option<(&str, &str)> {
    let digit_end = s
        .char_indices()
        .find(|(_, ch)| !ch.is_ascii_digit())
        .map_or(s.len(), |(idx, _)| idx);
    if digit_end == 0 {
        None
    } else {
        Some((&s[..digit_end], &s[digit_end..]))
    }
}

pub(crate) fn format_tokens(tokens: &[String]) -> String {
    let mut out = String::new();
    for (idx, curr) in tokens.iter().enumerate() {
        if idx == 0 {
            out.push_str(curr);
            continue;
        }
        let prev = tokens[idx - 1].as_str();
        let no_space = prev == "("
            || curr == ")"
            || (is_ascii_digits(curr) && prev == ")")
            || (prev == "(" && curr == "(")
            || (prev == ")" && curr == ")");

        if !no_space {
            out.push(' ');
        }
        out.push_str(curr);
    }
    out
}

/// Validates and normalizes an algorithm string for the specified cube dimension.
pub fn validate_formula(content: &str, mode: CubeMode) -> Result<ValidatedFormula, FormulaError> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(FormulaError::Empty);
    }

    let mut sanitized = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        match ch {
            '（' => sanitized.push('('),
            '）' => sanitized.push(')'),
            '’' | '‘' | '`' => sanitized.push('\''),
            other => sanitized.push(other),
        }
    }

    let mut depth: i32 = 0;
    for ch in sanitized.chars() {
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth < 0 {
                return Err(FormulaError::UnmatchedRightParen);
            }
        }
    }
    if depth != 0 {
        return Err(FormulaError::UnclosedLeftParen);
    }

    let tables = tables_for(mode);
    let parts = split_raw_parts(&sanitized);
    let mut tokens: Vec<String> = Vec::with_capacity(parts.len());

    for part in parts {
        if part.text == "(" || part.text == ")" {
            tokens.push(part.text);
            continue;
        }

        if is_ascii_digits(&part.text) {
            if tokens.last().map(String::as_str) != Some(")") {
                return Err(FormulaError::DanglingRepeatCount { count: part.text });
            }
            tokens.push(part.text);
            continue;
        }

        let mut working = part.text.as_str();
        if tokens.last().map(String::as_str) == Some(")")
            && (!part.preceded_by_space || !is_valid_move_token(working, mode))
        {
            if let Some((digits, rest)) = split_leading_digits(working) {
                tokens.push(digits.to_string());
                working = rest;
                if working.is_empty() {
                    continue;
                }
            }
        }

        let norm = normalize_candidate(working, tables);
        if tables.allowed.contains(&norm) {
            tokens.push(norm);
        } else {
            let seg_tokens = tokenize_spaceless_segment(working, mode, tables)?;
            tokens.extend(seg_tokens);
        }
    }

    let has_moves = tokens
        .iter()
        .any(|t| t != "(" && t != ")" && !is_ascii_digits(t));
    if !has_moves {
        return Err(FormulaError::NoMoves);
    }

    let formatted = format_tokens(&tokens);
    Ok(ValidatedFormula { formatted, tokens })
}

/// Formats an algorithm string into canonical spacing/notation when valid, or returns trimmed input.
pub fn format_formula(content: &str, mode: CubeMode) -> String {
    match validate_formula(content, mode) {
        Ok(validated) => validated.formatted,
        Err(_) => content.trim().to_string(),
    }
}

/// Tokenizes a valid algorithm string, returning an empty vector if invalid.
pub fn tokenize_formula(content: &str, mode: CubeMode) -> Vec<String> {
    match validate_formula(content, mode) {
        Ok(validated) => validated.tokens,
        Err(_) => Vec::new(),
    }
}
