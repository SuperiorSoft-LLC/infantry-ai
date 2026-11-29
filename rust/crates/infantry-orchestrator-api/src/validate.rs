// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! CLI-SHARE-1 (refactor plan #33): the ticket field validators the board enforces, in one place so a client (the
//! CLI) refuses exactly what the board refuses, with the same text. Pure functions: no I/O, no board state.

/// The effort levels a ticket or session takes.
pub const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// The context-limit range in tokens (0 / off clears it).
pub const CONTEXT_LIMIT_MIN: i32 = 10_000;
pub const CONTEXT_LIMIT_MAX: i32 = 10_000_000;

fn take(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `RoleIds.PATTERN`: `[a-z][a-z0-9-]{0,31}`.
pub fn role_pattern(r: &str) -> bool {
    let mut cs = r.chars();
    matches!(cs.next(), Some('a'..='z')) && r.len() <= 32 && cs.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `TicketRunner.problem` on a trimmed, lower-cased value (not `none`): `[A-Za-z0-9][A-Za-z0-9._-]{0,39}`.
pub fn runner_problem(v: &str) -> Option<String> {
    let mut cs = v.chars();
    let ok = matches!(cs.next(), Some(c) if c.is_ascii_alphanumeric())
        && v.chars().count() <= 40
        && cs.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    (!ok).then(|| format!("runner '{}' must be local, any or a runner name (letters, digits, . _ -, at most 40 characters)", take(v, 40)))
}

/// `EffortLevels.parse`: blank / off / none / default clear it (Ok(None)); a level in any case sets it.
pub fn parse_effort(raw: &str) -> Result<Option<String>, String> {
    let t = raw.trim().to_lowercase();
    if t.is_empty() || t == "off" || t == "none" || t == "default" {
        return Ok(None);
    }
    if EFFORT_LEVELS.contains(&t.as_str()) {
        Ok(Some(t))
    } else {
        Err(format!("unknown effort '{}': one of [{}] (or off)", take(&t, 40), EFFORT_LEVELS.join(", ")))
    }
}

/// The context-limit range check on a token count; 0 clears it.
pub fn context_limit_problem(v: i64) -> Option<String> {
    (v != 0 && !(CONTEXT_LIMIT_MIN as i64..=CONTEXT_LIMIT_MAX as i64).contains(&v))
        .then(|| format!("context limit {v} is out of range: {CONTEXT_LIMIT_MIN}..{CONTEXT_LIMIT_MAX} tokens (e.g. 200000 or 200k)"))
}

/// `ContextLimits.parse`: `200000`, `200k`, `1.5m`; blank / 0 / off / none clear it (Ok(None)); out of range is refused.
pub fn parse_context_limit(raw: &str) -> Result<Option<i32>, String> {
    let t = raw.trim().to_lowercase().replace(['_', ','], "");
    if t.is_empty() || t == "0" || t == "off" || t == "none" {
        return Ok(None);
    }
    let not = || format!("context limit '{}' is not a token count (e.g. 200000, 200k, 1m, or off)", take(raw, 20));
    let (num, mult) = match t.chars().last() {
        Some('k') => (&t[..t.len() - 1], 1_000.0),
        Some('m') => (&t[..t.len() - 1], 1_000_000.0),
        _ => (t.as_str(), 1.0),
    };
    let mut it = num.splitn(2, '.');
    let (a, b) = (it.next().unwrap_or(""), it.next());
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit());
    if !digits(a) || b.is_some_and(|b| !digits(b)) {
        return Err(not());
    }
    let v = (num.parse::<f64>().map_err(|_| not())? * mult).min(i32::MAX as f64) as i64;
    match context_limit_problem(v) {
        Some(m) => Err(m),
        None => Ok(Some(v as i32)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_validators_take_and_refuse_what_the_board_does() {
        assert!(role_pattern("backend") && role_pattern("version-control") && !role_pattern("Backend") && !role_pattern(""));
        assert!(runner_problem("my-box").is_none() && runner_problem("-x").is_some());
        assert_eq!(parse_effort(" HIGH ").unwrap().as_deref(), Some("high"));
        assert_eq!(parse_effort("off").unwrap(), None);
        assert_eq!(parse_effort("bogus").unwrap_err(), "unknown effort 'bogus': one of [low, medium, high, xhigh, max] (or off)");
        assert_eq!(parse_context_limit("200k").unwrap(), Some(200_000));
        assert_eq!(parse_context_limit("1.5M").unwrap(), Some(1_500_000));
        assert_eq!(parse_context_limit("off").unwrap(), None);
        assert!(parse_context_limit("200").unwrap_err().contains("out of range"));
        assert!(parse_context_limit("1e5").unwrap_err().contains("not a token count"));
    }
}
