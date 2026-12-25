// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! OVERLAP-RULE-1: "overlap" means build the gap. The worker rule every start brief carries (`OVERLAP_LINE`), the size
//! test behind it (`must_ask`), and the stale-fact guard: when a ticket is created, the `names` written in backticks in
//! its description are searched for in the repo and an "exists at <file:line>" line (or a warning) is appended to the brief.

use std::path::Path;

/// The worker rule (default for every worker, in the start brief).
pub const OVERLAP_LINE: &str = "OVERLAP RULE: if related code already exists, post ONE line `OVERLAP: <sha> covers <X>; building <Y>` and CONTINUE with \
the part not covered. Stop (post kind issue and ask the PM) only when the WHOLE ticket is already covered or you cannot tell. Size test: if more than half \
of the numbered items are already covered, ask; otherwise build the rest.";

pub const FACTS_BEGIN: &str = "<!-- FACTS (auto) -->";
pub const FACTS_END: &str = "<!-- /FACTS -->";
/// Most files the guard reads and most lines it appends (bounds, not preferences).
pub const FACT_MAX_FILES: usize = 4000;
pub const FACT_MAX_NAMES: usize = 20;
pub const FACT_FILE_BYTES: u64 = 512 * 1024;

/// The size test: more than half of `total` numbered items covered = ask the PM instead of building.
pub fn must_ask(total: usize, covered: usize) -> bool {
    total > 0 && covered * 2 > total
}

/// The names written in backticks: identifier-like tokens (`_ . : / -` allowed, no spaces), 3+ chars, no duplicates.
pub fn backticked_names(description: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (i, part) in strip_facts(description).split('`').enumerate() {
        let ok = i % 2 == 1
            && part.chars().count() >= 3
            && part.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '/' | '-'));
        if ok && !out.iter().any(|o| o == part) && out.len() < FACT_MAX_NAMES {
            out.push(part.to_string());
        }
    }
    out
}

const SKIP_DIRS: &[&str] = &["target", ".git", "node_modules", ".worktrees", "build", "dist"];

fn repo_files(root: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let Ok(ty) = e.file_type() else { continue };
            if ty.is_dir() {
                if !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()) {
                    stack.push(p);
                }
            } else if ty.is_file() && e.metadata().map(|m| m.len() <= FACT_FILE_BYTES).unwrap_or(false) {
                out.push(p);
                if out.len() >= FACT_MAX_FILES {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

/// The block to append to a description: one `exists at <file:line>` line per name found under `root`, or a warning
/// naming those not found. None when the description names nothing in backticks.
pub fn facts_block(description: &str, root: &Path) -> Option<String> {
    let names = backticked_names(description);
    if names.is_empty() {
        return None;
    }
    let files = repo_files(root);
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for n in &names {
        let mut at = files.iter().find(|f| n.contains('/') && rel(f) == n.trim_start_matches("./")).map(|f| format!("{}:1", rel(f)));
        if at.is_none() {
            'scan: for f in &files {
                let Ok(text) = std::fs::read_to_string(f) else { continue };
                for (i, line) in text.lines().enumerate() {
                    if line.contains(n.as_str()) {
                        at = Some(format!("{}:{}", rel(f), i + 1));
                        break 'scan;
                    }
                }
            }
        }
        match at {
            Some(a) => found.push(format!("- `{n}` exists at {a}")),
            None => missing.push(format!("`{n}`")),
        }
    }
    if !missing.is_empty() {
        found.push(format!("- WARNING: not found in the repo (may be stale, or new work): {}", missing.join(", ")));
    }
    Some(found.join("\n"))
}

/// The description with its FACTS block (if any) replaced by a fresh one.
pub fn with_facts(description: &str, root: &Path) -> String {
    let base = strip_facts(description);
    match facts_block(base, root) {
        Some(b) => format!("{}\n\n{FACTS_BEGIN}\n{b}\n{FACTS_END}", base.trim_end()),
        None => base.to_string(),
    }
}

pub fn strip_facts(description: &str) -> &str {
    match (description.find(FACTS_BEGIN), description.find(FACTS_END)) {
        (Some(b), Some(e)) if e > b => description[..b].trim_end(),
        _ => description,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fake_repo(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("overlap-rule-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("src")).unwrap();
        fs::create_dir_all(d.join("target")).unwrap();
        fs::write(d.join("src/a.rs"), "fn one() {}\nfn agent_roster() {}\n").unwrap();
        fs::write(d.join("target/junk.rs"), "fn only_in_target() {}\n").unwrap();
        d
    }

    #[test]
    fn names_come_from_backticks_only() {
        let n = backticked_names("Add `agent_roster` and `src/a.rs`, run `cargo test -p x` and `ab`, again `agent_roster`.");
        assert_eq!(n, vec!["agent_roster".to_string(), "src/a.rs".to_string()]);
    }

    #[test]
    fn found_names_get_file_line_and_missing_ones_a_warning() {
        let d = fake_repo("found");
        let b = facts_block("Use `agent_roster`, `ghost_frame` and `only_in_target`.", &d).unwrap();
        assert!(b.contains("`agent_roster` exists at src/a.rs:2"), "{b}");
        assert!(b.contains("WARNING") && b.contains("`ghost_frame`") && b.contains("`only_in_target`"), "{b}");
        assert!(facts_block("no backticks here", &d).is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn with_facts_is_idempotent() {
        let d = fake_repo("idem");
        let once = with_facts("Do `agent_roster`.", &d);
        assert!(once.contains(FACTS_BEGIN) && once.contains("exists at"));
        assert_eq!(with_facts(&once, &d), once);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn size_test_is_more_than_half() {
        assert!(!must_ask(4, 2));
        assert!(must_ask(4, 3));
        assert!(!must_ask(0, 0));
    }

    #[test]
    fn default_brief_carries_the_rule() {
        assert!(OVERLAP_LINE.contains("OVERLAP: <sha> covers <X>; building <Y>") && OVERLAP_LINE.contains("more than half"));
    }
}
