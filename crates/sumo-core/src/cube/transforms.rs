//! Algorithm expansion, inversion, left-right mirroring, and Y-axis rotation transforms.

use crate::cube::moves::{
    format_tokens, is_ascii_digits, normalize_token, validate_formula, FormulaError,
};
use crate::domain::CubeMode;

const MAX_REPEAT_MULTIPLIER: usize = 1024;
const MAX_EXPANDED_MOVES: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MoveSuffix {
    Plain,
    Prime,
    Double,
    DoublePrime,
}

impl MoveSuffix {
    const fn as_str(self) -> &'static str {
        match self {
            MoveSuffix::Plain => "",
            MoveSuffix::Prime => "'",
            MoveSuffix::Double => "2",
            MoveSuffix::DoublePrime => "2'",
        }
    }

    const fn flip(self) -> MoveSuffix {
        match self {
            MoveSuffix::Plain => MoveSuffix::Prime,
            MoveSuffix::Prime => MoveSuffix::Plain,
            MoveSuffix::Double | MoveSuffix::DoublePrime => MoveSuffix::Double,
        }
    }

    const fn clean_double(self) -> MoveSuffix {
        match self {
            MoveSuffix::DoublePrime => MoveSuffix::Double,
            other => other,
        }
    }
}

fn split_move_suffix(token: &str) -> (&str, MoveSuffix) {
    if let Some(base) = token.strip_suffix("2'") {
        (base, MoveSuffix::DoublePrime)
    } else if let Some(base) = token.strip_suffix('2') {
        (base, MoveSuffix::Double)
    } else if let Some(base) = token.strip_suffix('\'') {
        (base, MoveSuffix::Prime)
    } else {
        (token, MoveSuffix::Plain)
    }
}

fn parse_repeat_multiplier(count_str: &str) -> Result<usize, FormulaError> {
    let mult = count_str
        .parse::<usize>()
        .map_err(|_| FormulaError::RepeatCountTooLarge {
            count: count_str.to_string(),
        })?;
    if mult > MAX_REPEAT_MULTIPLIER {
        return Err(FormulaError::RepeatCountTooLarge {
            count: count_str.to_string(),
        });
    }
    Ok(mult)
}

/// Expands parentheses and repeat multipliers (e.g. `(R U R' U')3`) into a flat move sequence.
pub fn expand_moves_for_mode(content: &str, mode: CubeMode) -> Result<Vec<String>, FormulaError> {
    let validated = validate_formula(content, mode)?;
    let tokens = &validated.tokens;
    let mut stack: Vec<Vec<String>> = vec![Vec::new()];

    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        if token == "(" {
            stack.push(Vec::new());
        } else if token == ")" {
            let group = if stack.len() > 1 {
                stack.pop().unwrap_or_default()
            } else {
                Vec::new()
            };
            let mut mult: usize = 1;
            if i + 1 < tokens.len() && is_ascii_digits(&tokens[i + 1]) {
                mult = parse_repeat_multiplier(&tokens[i + 1])?;
                i += 1;
            }
            if let Some(target) = stack.last_mut() {
                let added = group.len().saturating_mul(mult);
                if target.len().saturating_add(added) > MAX_EXPANDED_MOVES {
                    return Err(FormulaError::RepeatCountTooLarge {
                        count: mult.to_string(),
                    });
                }
                for _ in 0..mult {
                    target.extend(group.iter().cloned());
                }
            }
        } else if is_ascii_digits(token) {
            if let Some(target) = stack.last_mut() {
                if let Some(prev) = target.last().cloned() {
                    let mult = parse_repeat_multiplier(token)?;
                    if target.len().saturating_add(mult.saturating_sub(1)) > MAX_EXPANDED_MOVES {
                        return Err(FormulaError::RepeatCountTooLarge {
                            count: token.clone(),
                        });
                    }
                    for _ in 1..mult {
                        target.push(prev.clone());
                    }
                }
            }
        } else if let Some(target) = stack.last_mut() {
            if target.len() >= MAX_EXPANDED_MOVES {
                return Err(FormulaError::RepeatCountTooLarge {
                    count: target.len().to_string(),
                });
            }
            target.push(token.clone());
        }
        i += 1;
    }

    Ok(stack.into_iter().next().unwrap_or_default())
}

/// Computes the inverse of a single move token (e.g. `R -> R'`, `R' -> R`, `R2' -> R2`).
pub fn invert_move_token(token: &str) -> String {
    let normalized = normalize_token(token);
    let (base, suffix) = split_move_suffix(&normalized);
    format!("{base}{}", suffix.flip().as_str())
}

/// Computes the exact inverse (setup) formula for any 2x2 / 3x3 / 4x4 algorithm.
pub fn invert_formula(content: &str, mode: CubeMode) -> Result<String, FormulaError> {
    let expanded = expand_moves_for_mode(content, mode)?;
    if expanded.is_empty() {
        return Err(FormulaError::NoMoves);
    }
    let inverted: Vec<String> = expanded
        .iter()
        .rev()
        .map(|t| invert_move_token(t))
        .collect();
    Ok(format_tokens(&inverted))
}

fn swap_lr_base(base: &str) -> &str {
    match base {
        "R" => "L",
        "L" => "R",
        "r" => "l",
        "l" => "r",
        "Rw" => "Lw",
        "Lw" => "Rw",
        "2R" => "2L",
        "2L" => "2R",
        "MR" => "ML",
        "ML" => "MR",
        "3Rw" => "3Lw",
        "3Lw" => "3Rw",
        other => other,
    }
}

/// Mirrors a single move token across the Left-Right (YZ) plane.
pub fn mirror_move_token_lr(token: &str) -> String {
    let normalized = normalize_token(token);
    let (base, suffix) = split_move_suffix(&normalized);
    if base == "M" || base == "x" {
        return format!("{base}{}", suffix.clean_double().as_str());
    }
    let swapped = swap_lr_base(base);
    format!("{swapped}{}", suffix.flip().as_str())
}

/// Computes the Left-Right mirror of an algorithm while preserving parentheses and repeat counts.
pub fn mirror_formula_lr(content: &str, mode: CubeMode) -> Result<String, FormulaError> {
    let validated = validate_formula(content, mode)?;
    let mirrored: Vec<String> = validated
        .tokens
        .iter()
        .map(|t| {
            if t == "(" || t == ")" || is_ascii_digits(t) {
                t.clone()
            } else {
                mirror_move_token_lr(t)
            }
        })
        .collect();
    Ok(format_tokens(&mirrored))
}

/// Maps `(base, inverted_sign)` for one clockwise `y` quarter-turn (`R -> F -> L -> B -> R`).
fn rotate_base_y_once(base: &str) -> (&str, bool) {
    match base {
        "R" => ("F", false),
        "F" => ("L", false),
        "L" => ("B", false),
        "B" => ("R", false),
        "r" => ("f", false),
        "f" => ("l", false),
        "l" => ("b", false),
        "b" => ("r", false),
        "Rw" => ("Fw", false),
        "Fw" => ("Lw", false),
        "Lw" => ("Bw", false),
        "Bw" => ("Rw", false),
        "2R" => ("2F", false),
        "2F" => ("2L", false),
        "2L" => ("2B", false),
        "2B" => ("2R", false),
        "MR" => ("MF", false),
        "MF" => ("ML", false),
        "ML" => ("MB", false),
        "MB" => ("MR", false),
        "3Rw" => ("3Fw", false),
        "3Fw" => ("3Lw", false),
        "3Lw" => ("3Bw", false),
        "3Bw" => ("3Rw", false),
        // M follows L (+X) -> rotated by y maps to +Z = S'
        "M" => ("S", true),
        // S follows F (-Z) -> rotated by y maps to +X = M
        "S" => ("M", false),
        // x follows R (-X) -> rotated by y maps to -Z = z
        "x" => ("z", false),
        // z follows F (-Z) -> rotated by y maps to +X = x'
        "z" => ("x", true),
        // U, D, E, y and their wide/inner variants are invariant around Y
        other => (other, false),
    }
}

fn rotate_move_token_y(token: &str, quarter_turns: i8) -> String {
    let mut current = token.to_string();
    for _ in 0..quarter_turns {
        let (base, suffix) = split_move_suffix(&current);
        let (next_base, negate) = rotate_base_y_once(base);
        let next_suffix = if negate { suffix.flip() } else { suffix };
        current = format!("{next_base}{}", next_suffix.as_str());
    }
    current
}

/// Rotates an algorithm around the Y axis by `turns` clockwise 90-degree `y` steps (`R -> F -> L -> B`).
pub fn rotate_formula_y(content: &str, turns: i8, mode: CubeMode) -> Result<String, FormulaError> {
    let validated = validate_formula(content, mode)?;
    let quarter = turns.rem_euclid(4);
    if quarter == 0 {
        return Ok(validated.formatted);
    }

    let rotated: Vec<String> = validated
        .tokens
        .iter()
        .map(|t| {
            if t == "(" || t == ")" || is_ascii_digits(t) {
                t.clone()
            } else {
                rotate_move_token_y(t, quarter)
            }
        })
        .collect();
    Ok(format_tokens(&rotated))
}
