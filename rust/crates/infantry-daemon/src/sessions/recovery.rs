// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! RESUME-FALLBACK-1: a session whose provider conversation can no longer be resumed (its record was zeroed by a power
//! loss, or the CLI answers that it does not know it) starts a FRESH conversation in the same folder instead of failing
//! the resume on every turn. The fresh conversation gets the session's first prompt again (for a board worker: the
//! ticket brief), a note that the earlier conversation was lost, and the turn that was asked for.
//!
//! The first prompt is kept beside the session store (flushed to the disk), since the daemon itself may be what
//! restarted.
use std::path::{Path, PathBuf};

const DIR: &str = "session-first-prompts";

fn path(state_dir: &Path, sid: &str) -> PathBuf {
    state_dir.join(DIR).join(format!("{sid}.txt"))
}

/// Keeps `prompt` as the first prompt of `sid`'s current conversation.
pub(super) fn keep(state_dir: &Path, sid: &str, prompt: &str) {
    if prompt.trim().is_empty() {
        return;
    }
    if let Err(e) = infantry_core::durable::write_atomic(&path(state_dir, sid), prompt) {
        eprintln!("[infantry] could not keep the first prompt of session {sid}: {e}");
    }
}

pub(super) fn saved(state_dir: &Path, sid: &str) -> Option<String> {
    std::fs::read_to_string(path(state_dir, sid)).ok().filter(|t| !t.trim().is_empty())
}

pub(super) fn remove(state_dir: &Path, sid: &str) {
    let _ = std::fs::remove_file(path(state_dir, sid));
}

/// The note the fresh conversation starts with.
pub fn note(why: &str) -> String {
    format!(
        "[infantry] The previous conversation of this session was lost ({why}). This is a FRESH conversation in the same \
         folder and branch. Continue from your last commit: check `git status` and `git log` first, then carry on with \
         the work."
    )
}

/// The turn a fresh conversation gets: the first prompt (when one was kept and it is not the turn itself), the note,
/// then the turn.
pub fn prompt(first: Option<&str>, why: &str, text: &str) -> String {
    let note = note(why);
    match first.filter(|f| f.trim() != text.trim()) {
        Some(f) => format!("{f}\n\n---\n\n{note}\n\n{text}"),
        None => format!("{note}\n\n{text}"),
    }
}

/// The line the session's own log shows.
pub fn notice(lost: &str, why: &str, folder: &str) -> String {
    format!(
        "[infantry] conversation {lost} can not be resumed ({why}): started a FRESH conversation in {folder}, with the \
         session's first prompt sent again and a note that the earlier conversation was lost"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fresh_prompt_carries_the_brief_the_note_and_the_turn() {
        let p = prompt(Some("BRIEF"), "its transcript is all NUL bytes", "continue");
        assert!(p.starts_with("BRIEF\n\n---\n\n"));
        assert!(p.contains("previous conversation of this session was lost (its transcript is all NUL bytes)"));
        assert!(p.ends_with("\n\ncontinue"));
        assert!(!prompt(Some("go"), "x", "go").contains("---"), "a first prompt equal to the turn is not sent twice");
        assert!(prompt(None, "x", "go").starts_with("[infantry] The previous conversation"));
    }

    #[test]
    fn keeps_reads_and_removes_the_first_prompt() {
        let dir = std::env::temp_dir().join(format!("infantry-recovery-{}", uuid::Uuid::new_v4()));
        keep(&dir, "s1", "BRIEF");
        assert_eq!(saved(&dir, "s1").as_deref(), Some("BRIEF"));
        remove(&dir, "s1");
        assert_eq!(saved(&dir, "s1"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
