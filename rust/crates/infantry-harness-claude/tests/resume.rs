// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! RESUME-FALLBACK-1: a resume id whose transcript a power loss zeroed (or emptied, or garbled) is never passed to
//! `claude --resume` (claude answers "No conversation found" on every start); it starts fresh under a new id.

mod common;

use common::FakeProbe;
use infantry_harness::{Harness, LaunchRequest};
use infantry_harness_claude::{transcript, ClaudeHarness, TranscriptState};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ID: &str = "a857ffc8-0000-4000-8000-000000000001";
const CWD: &str = "C:/repo/.worktrees/ticket-3c9c0463";

fn transcript_at() -> PathBuf {
    PathBuf::from("/home/u/.claude").join("projects").join(transcript::slug(CWD)).join(format!("{ID}.jsonl"))
}

fn harness(file: Option<&str>) -> ClaudeHarness {
    let mut p = FakeProbe::with_home("/home/u");
    if let Some(text) = file {
        p = p.file(transcript_at(), text);
    }
    ClaudeHarness::for_host(Arc::new(p))
}

/// The id flag and value the launch passes.
fn launched(h: &ClaudeHarness) -> (String, String) {
    let mut req = LaunchRequest::new(PathBuf::from(CWD));
    req.resume = Some(ID.into());
    let plan = h.launch(&req).expect("launch plan");
    let a = &plan.spec.args;
    let i = a.iter().position(|x| x == "--resume" || x == "--session-id").expect("an id flag");
    (a[i].clone(), a[i + 1].clone())
}

#[test]
fn a_good_transcript_is_resumed() {
    let h = harness(Some("{\"type\":\"user\",\"sessionId\":\"x\"}\n{\"type\":\"assistant\"\n"));
    assert_eq!(launched(&h), ("--resume".into(), ID.into()));
    assert_eq!(h.resume_problem(Path::new(CWD), ID), None);
}

#[test]
fn a_transcript_of_nul_bytes_starts_fresh_under_a_new_id() {
    let h = harness(Some(&"\0".repeat(812 * 1024)));
    let (flag, id) = launched(&h);
    assert_eq!(flag, "--session-id");
    assert_ne!(id, ID, "the zeroed file still holds the old id");
    assert!(matches!(h.transcript_state(Path::new(CWD), ID), TranscriptState::Broken(w) if w.contains("NUL")));
    assert!(h.resume_problem(Path::new(CWD), ID).is_some_and(|w| w.contains("NUL")));
}

#[test]
fn an_empty_or_garbled_transcript_starts_fresh() {
    for text in ["", "  \n", "not json at all\n\0\0\0"] {
        let h = harness(Some(text));
        assert_eq!(launched(&h).0, "--session-id", "{text:?}");
        assert!(h.resume_problem(Path::new(CWD), ID).is_some(), "{text:?}");
    }
}

#[test]
fn a_missing_transcript_keeps_g2_same_id_and_reports_the_problem() {
    let h = harness(None);
    assert_eq!(launched(&h), ("--session-id".into(), ID.into()));
    assert!(h.resume_problem(Path::new(CWD), ID).is_some_and(|w| w.contains("no transcript")));
}

#[test]
fn no_conversation_found_is_a_refused_resume() {
    let h = harness(None);
    assert!(h.resume_refused("[harness] the interactive claude exited (code 1); screen: No conversation found with session ID: a857"));
    assert!(!h.resume_refused("the interactive claude exited (code 1)"));
}
