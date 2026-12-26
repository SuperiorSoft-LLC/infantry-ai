// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! LATE-ALLOW-1: a late Allow wakes the agent that asked. An `app_action` (or personal-app install) the OS answered
//! `waiting` is answered later by the person, by which time the agent has usually ended its turn and nobody polls. The
//! bridge sends `answer_watch` `{sessionId, rid, path, label?, expireSec?, pollMs?}` (path = `<home>/inbox/<rid>.result.json`);
//! the daemon follows that file and, when its state leaves `waiting` (done, declined, refused, failed) or the watch
//! expires, delivers one message into the asking session (a turn when it is at rest, else queued). A repeated
//! registration of the same (session, rid) is a no-op.
use crate::sessions::Daemon;
use infantry_core::frames::{Envelope, FrameCtx, FrameUnit, Refusal};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const ANSWER_WATCH: &str = "answer_watch";
const FRAMES: &[&str] = &[ANSWER_WATCH];
/// Default seconds a watch lives before it tells the agent the request expired.
pub const EXPIRE_SEC: u64 = 24 * 3600;
/// Default (and floor) milliseconds between reads of the result file.
pub const POLL_MS: u64 = 2000;
pub const POLL_MS_MIN: u64 = 50;

pub struct AnswerWatch {
    daemon: Arc<Daemon>,
    live: Arc<Mutex<HashSet<String>>>,
}

impl AnswerWatch {
    pub fn new(daemon: Arc<Daemon>) -> Arc<Self> {
        Arc::new(Self { daemon, live: Arc::new(Mutex::new(HashSet::new())) })
    }
}

fn valid_rid(r: &str) -> bool {
    !r.is_empty() && r.len() <= 80 && r.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// The state and message of the result file, if it parses.
fn read_state(path: &Path) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let g = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Some((g("state"), g("message")))
}

/// The text the agent is woken with.
pub fn notice(label: &str, rid: &str, state: &str, message: &str) -> String {
    let what = if label.is_empty() { "your request".to_string() } else { format!("your request \"{label}\"") };
    match state {
        "expired" => format!("[infantry] {what} (requestId {rid}) got no answer in time and expired. Ask again if you still need it."),
        "declined" => format!("[infantry] {what} (requestId {rid}) was DECLINED by the person. {message}").trim_end().to_string(),
        s => format!("[infantry] {what} (requestId {rid}) was answered late: {s}. {message} Read the result with requestId {rid}.").replace(" . ", ". "),
    }
}

/// Follow `path` until its state leaves `waiting` or `expire` passes; returns the final (state, message).
pub fn follow(path: &Path, poll: Duration, expire: Duration, stop: &dyn Fn() -> bool) -> Option<(String, String)> {
    let start = Instant::now();
    loop {
        if let Some((s, m)) = read_state(path) {
            if !s.is_empty() && s != "waiting" {
                return Some((s, m));
            }
        }
        if stop() {
            return None;
        }
        if start.elapsed() >= expire {
            return Some(("expired".into(), String::new()));
        }
        std::thread::sleep(poll);
    }
}

impl FrameUnit for AnswerWatch {
    fn name(&self) -> &'static str {
        "answer-watch"
    }
    fn frames(&self) -> &'static [&'static str] {
        FRAMES
    }
    fn handle(&self, env: &Envelope, _ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        let t = ANSWER_WATCH;
        let d: Value = serde_json::from_str(&env.data).map_err(|_| Refusal::new(t, "expects JSON"))?;
        let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
        let (sid, rid, label) = (s("sessionId"), s("rid"), s("label").chars().take(120).collect::<String>());
        if sid.is_empty() || self.daemon.record(&sid).is_none() {
            return Err(Refusal::new(t, "unknown session"));
        }
        if !valid_rid(&rid) {
            return Err(Refusal::new(t, "not a request id"));
        }
        let path = PathBuf::from(s("path"));
        let name_ok = path.file_name().and_then(|n| n.to_str()) == Some(format!("{rid}.result.json").as_str());
        let dir_ok = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("inbox");
        if !path.is_absolute() || !name_ok || !dir_ok {
            return Err(Refusal::new(t, "path must be <home>/inbox/<rid>.result.json"));
        }
        let expire = Duration::from_secs(d.get("expireSec").and_then(Value::as_u64).filter(|x| *x > 0).unwrap_or(EXPIRE_SEC));
        let poll = Duration::from_millis(d.get("pollMs").and_then(Value::as_u64).unwrap_or(POLL_MS).max(POLL_MS_MIN));
        let key = format!("{sid}/{rid}");
        let fresh = self.live.lock().unwrap().insert(key.clone());
        if fresh {
            let (daemon, live) = (self.daemon.clone(), self.live.clone());
            // The harness spawns tokio tasks on delivery: keep the daemon's runtime entered on this thread.
            let rt = tokio::runtime::Handle::try_current().ok();
            std::thread::spawn(move || {
                let _entered = rt.as_ref().map(|h| h.enter());
                let gone = || daemon.record(&sid).is_none();
                if let Some((state, msg)) = follow(&path, poll, expire, &gone) {
                    let _ = daemon.deliver(&sid, &notice(&label, &rid, &state, &msg));
                }
                live.lock().unwrap().remove(&key);
            });
        }
        let mut e = Envelope::new("answer_watch_ok", json!({"watching": fresh}).to_string());
        e.session_id = env.session_id.clone();
        e.request_id = env.request_id.clone();
        Ok(vec![e])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("aw-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(d.join("inbox")).unwrap();
        d
    }

    #[test]
    fn a_late_answer_ends_the_watch_with_its_state() {
        let p = tmp().join("inbox/a1.result.json");
        std::fs::write(&p, r#"{"state":"waiting"}"#).unwrap();
        let q = p.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            std::fs::write(&q, r#"{"state":"done","message":"3 events added"}"#).unwrap();
        });
        let r = follow(&p, Duration::from_millis(20), Duration::from_secs(5), &|| false).unwrap();
        h.join().unwrap();
        assert_eq!(r, ("done".into(), "3 events added".into()));
        assert!(notice("events.add", "a1", &r.0, &r.1).contains("answered late: done"));
    }

    #[test]
    fn decline_and_expiry_have_their_own_words() {
        assert!(notice("x", "a1", "declined", "").contains("DECLINED"));
        let p = tmp().join("inbox/a2.result.json");
        let r = follow(&p, Duration::from_millis(10), Duration::from_millis(60), &|| false).unwrap();
        assert_eq!(r.0, "expired");
        assert!(notice("x", "a2", "expired", "").contains("expired"));
    }

    #[test]
    fn a_vanished_session_stops_the_watch() {
        let p = tmp().join("inbox/a3.result.json");
        assert!(follow(&p, Duration::from_millis(10), Duration::from_secs(5), &|| true).is_none());
    }

    /// Subtask 2: the agent's turn is over, the answer comes later, the asking session gets the result as a new turn.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_at_rest_is_woken_by_the_late_answer() {
        use crate::sessions::{Config, NewOpts};
        let dir = std::env::temp_dir().join(format!("aw-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("inbox")).unwrap();
        let daemon = Daemon::new(Arc::new(crate::harness::stub::Stub { start_ms: 5, line_ms: 5 }), Config::new(dir.clone(), dir.clone())).unwrap();
        let sid = daemon.launch(NewOpts { prompt: Some("go".into()), ..Default::default() }).unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await; // the first turn ends
        let path = dir.join("inbox/a9.result.json");
        std::fs::write(&path, r#"{"state":"waiting"}"#).unwrap();
        let unit = AnswerWatch::new(daemon.clone());
        let data = json!({"sessionId": sid, "rid": "a9", "path": path.to_string_lossy(), "label": "battalion-calendar events.add", "pollMs": 50}).to_string();
        let ctx = FrameCtx { conn_id: 1, owner: true, bus: infantry_core::bus::EventBus::new(16) };
        let out = unit.handle(&Envelope::new(ANSWER_WATCH, data.clone()), &ctx).unwrap();
        assert!(out[0].data.contains("true"));
        assert!(unit.handle(&Envelope::new(ANSWER_WATCH, data), &ctx).unwrap()[0].data.contains("false"), "same request is watched once");
        tokio::time::sleep(Duration::from_millis(200)).await;
        std::fs::write(&path, r#"{"state":"done","message":"3 events added"}"#).unwrap();
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let (lines, _) = daemon.transcript_tail(&sid, 200).unwrap();
        assert!(lines.iter().any(|l| l.to_string().contains("answered late: done")), "{lines:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
