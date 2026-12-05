// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! RESUME-FALLBACK-1: after a power loss the daemon restarts and a worker's provider conversation is gone (its
//! transcript zeroed). The next turn into the session (the auto-continue, or the owner's "continue") must not resume it
//! again and again: it starts a FRESH conversation in the same folder, with the session's first prompt (the brief), a
//! note that the conversation was lost, and the turn.
use infantry_daemon::harness::{Capabilities, EventSink, Harness, HarnessEvent, HarnessSession, OpenRequest, RunStart, Turn, TurnEnd};
use infantry_daemon::sessions::{Config, Daemon, NewOpts};
use infantry_protocol::session::SessionState;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// (prompt, resume id, folder) of every turn a fake session was sent.
type Turns = Arc<Mutex<Vec<(String, Option<String>, PathBuf)>>>;

struct Fake {
    turns: Turns,
    /// The conversation whose record the harness can tell is broken.
    broken: Option<String>,
    /// Every resume is answered "No conversation found" (a record the check could not see).
    refuse: bool,
}

impl Harness for Fake {
    fn name(&self) -> &str {
        "fake"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
    fn open(&self, req: OpenRequest, sink: EventSink) -> Result<Box<dyn HarnessSession>, String> {
        Ok(Box::new(FakeSession { turns: self.turns.clone(), refuse: self.refuse, cwd: req.cwd, sink }))
    }
    fn resume_problem(&self, _cwd: &Path, id: &str) -> Option<String> {
        (self.broken.as_deref() == Some(id)).then(|| "its transcript is all NUL bytes".to_string())
    }
    fn resume_refused(&self, output: &str) -> bool {
        output.contains("No conversation found")
    }
}

struct FakeSession {
    turns: Turns,
    refuse: bool,
    cwd: PathBuf,
    sink: EventSink,
}

impl HarnessSession for FakeSession {
    fn send_turn(&mut self, turn: Turn) -> Result<RunStart, String> {
        let n = {
            let mut t = self.turns.lock().unwrap();
            t.push((turn.prompt.clone(), turn.resume.clone(), self.cwd.clone()));
            t.len()
        };
        let sink = self.sink.clone();
        let refused = self.refuse && turn.resume.is_some();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if refused {
                sink.emit(HarnessEvent::Stderr("[harness] the CLI exited (code 1); screen: No conversation found with session ID".into()));
                sink.emit(HarnessEvent::TurnEnded { end: TurnEnd::Failed, exit_code: None, reason: Some("exited (code 1)".into()), process_alive: false });
                tokio::time::sleep(Duration::from_millis(20)).await;
                sink.emit(HarnessEvent::Exited { code: Some(1) });
            } else {
                sink.emit(HarnessEvent::ProviderSession(format!("conv-{n}")));
                sink.emit(HarnessEvent::TurnEnded { end: TurnEnd::Completed, exit_code: Some(0), reason: None, process_alive: false });
            }
        });
        Ok(RunStart { pid: None, provider_session_id: turn.resume })
    }
    fn interrupt(&mut self) -> bool {
        false
    }
    fn close(&mut self, _force: bool) {}
    fn process_alive(&self) -> bool {
        false
    }
}

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("infantry-resume-fallback-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("worktree")).unwrap();
    d
}

fn daemon(dir: &Path, turns: &Turns, broken: Option<&str>, refuse: bool) -> Arc<Daemon> {
    let h = Fake { turns: turns.clone(), broken: broken.map(String::from), refuse };
    Daemon::new(Arc::new(h), Config::new(dir.join("state"), dir.to_path_buf())).unwrap()
}

async fn settle(d: &Daemon, sid: &str) -> infantry_protocol::session::SessionRecord {
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        if d.turn_active(sid) == Some(false) {
            return d.record(sid).unwrap();
        }
    }
    panic!("the turn of {sid} never ended");
}

/// A worker started with BRIEF in `worktree`, run once (conversation conv-1), then the daemon restarts.
async fn worker_before_the_power_loss(dir: &Path, turns: &Turns) -> String {
    let d = daemon(dir, turns, None, false);
    let wt = dir.join("worktree").to_string_lossy().into_owned();
    let sid = d.launch(NewOpts { cwd: Some(wt), prompt: Some("BRIEF: do ticket 3c9c0463".into()), ..Default::default() }).unwrap();
    let r = settle(&d, &sid).await;
    assert_eq!(r.provider_session_id.as_deref(), Some("conv-1"));
    d.flush();
    sid
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zeroed_conversation_starts_fresh_in_the_same_folder_with_the_brief() {
    let dir = temp("nul");
    let turns: Turns = Default::default();
    let sid = worker_before_the_power_loss(&dir, &turns).await;

    // The daemon comes back; the harness can tell conv-1's transcript is all NUL bytes.
    let d = daemon(&dir, &turns, Some("conv-1"), false);
    d.deliver(&sid, "The daemon restarted and your last turn was cut. Continue where you left off.").unwrap();
    let r = settle(&d, &sid).await;

    let t = turns.lock().unwrap().clone();
    assert_eq!(t.len(), 2, "{t:?}");
    let (prompt, resume, cwd) = &t[1];
    assert_eq!(resume, &None, "a zeroed conversation is never resumed");
    assert_eq!(cwd, &t[0].2, "the fresh conversation runs in the same worktree");
    assert!(prompt.starts_with("BRIEF: do ticket 3c9c0463"), "the brief is sent again: {prompt}");
    assert!(prompt.contains("previous conversation of this session was lost (its transcript is all NUL bytes)"), "{prompt}");
    assert!(prompt.ends_with("Continue where you left off."), "{prompt}");
    assert_eq!(r.state, SessionState::Idle);
    assert_eq!(r.provider_session_id.as_deref(), Some("conv-2"), "the new conversation is what a later turn resumes");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_the_cli_refuses_is_not_retried_but_started_fresh() {
    let dir = temp("refused");
    let turns: Turns = Default::default();
    let sid = worker_before_the_power_loss(&dir, &turns).await;

    // The check sees nothing wrong, but the CLI answers "No conversation found".
    let d = daemon(&dir, &turns, None, true);
    d.deliver(&sid, "continue").unwrap();
    let r = settle(&d, &sid).await;

    let t = turns.lock().unwrap().clone();
    assert_eq!(t.len(), 3, "the refused resume, then ONE fresh start: {t:?}");
    assert_eq!(t[1].1.as_deref(), Some("conv-1"));
    let (prompt, resume, cwd) = &t[2];
    assert_eq!(resume, &None);
    assert_eq!(cwd, &t[0].2);
    assert!(prompt.starts_with("BRIEF: do ticket 3c9c0463") && prompt.ends_with("continue"), "{prompt}");
    assert_eq!(r.state, SessionState::Idle, "the turn ends well, not failed: {:?}", r.last_error);
    assert_eq!(r.provider_session_id.as_deref(), Some("conv-3"));
    let _ = std::fs::remove_dir_all(&dir);
}
