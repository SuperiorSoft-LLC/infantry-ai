// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! DAEMON-HANG-1: hang self-detection, and the bound on a stop.
//!
//! Every client frame is "in flight" from the moment it starts until it returns (a unit frame such as `plugin_tool_call`
//! on the blocking pool, a session frame on the connection). A watchdog on its own OS thread (never the blocking pool,
//! which a hang can fill) looks every `limits.health.hangCheckSec`. A call still running after `limits.health.hangAfterSec`
//! is a hang, and it is never silent: it is written to `<state>/health/hangs/hang-<ms>-pid<pid>.txt` (the stalled calls,
//! every call in flight, the runtime's task counts), journaled (`hang` in `events.jsonl`), logged on stderr and raised
//! as an owner notice. With `health.hangRestart` on (default off) the daemon then stops cleanly, within
//! `limits.health.stopBoundSec`, and the app's supervisor starts it again.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Hang files live in `<state>/health/hangs/`.
pub const HANGS_DIR: &str = "hangs";
pub const HANG_AFTER_KEY: &str = "limits.health.hangAfterSec";
/// `limits.health.hangAfterSec` default: a frame still running after this long is a hang (0 turns the watchdog off).
pub const HANG_AFTER_SEC: u64 = 60;
pub const HANG_CHECK_KEY: &str = "limits.health.hangCheckSec";
/// `limits.health.hangCheckSec` default: how often the watchdog looks.
pub const HANG_CHECK_SEC: u64 = 5;
pub const HANG_FILES_KEY: &str = "limits.health.hangFiles";
/// `limits.health.hangFiles` default: hang files kept (the oldest are deleted past this).
pub const HANG_FILES_KEEP: usize = 20;
/// `health.hangRestart` (default off): after a hang is written, the daemon stops cleanly so its supervisor starts it again.
pub const HANG_RESTART_KEY: &str = "health.hangRestart";
pub const STOP_BOUND_KEY: &str = "limits.health.stopBoundSec";
/// Each step of a stop (draining connections, ending sessions, the runtime's blocking tasks) gives up after this long,
/// so one stuck call never keeps the daemon (or the app) from closing.
/// `limits.health.stopBoundSec` default: seconds each step of a stop may take.
pub const STOP_BOUND_SEC: u64 = 20;
/// The watchdog's sleep slice, so a stopping daemon's watchdog ends promptly.
const WATCH_SLICE_MS: u64 = 200;

/// One frame in flight.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: u64,
    /// The frame type (`plugin_tool_call`, `ticket_move`, ...).
    pub frame: String,
    /// What the frame names: the tool and the calling session for a tool call; empty otherwise.
    pub detail: String,
    pub started_ms: i64,
    /// The thread it runs on.
    pub thread: String,
}

/// The calls in flight. A call leaves when its [`Running`] guard drops (also when its handler panics).
#[derive(Default)]
pub struct InFlight {
    next: AtomicU64,
    calls: Mutex<BTreeMap<u64, (Call, bool)>>,
}

pub struct Running<'a> {
    calls: &'a InFlight,
    id: u64,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.calls.calls.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.id);
    }
}

impl InFlight {
    pub fn begin(&self, frame: &str, detail: String, now_ms: i64) -> Running<'_> {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let thread = std::thread::current();
        let thread = format!("{} {:?}", thread.name().unwrap_or("unnamed"), thread.id());
        let call = Call { id, frame: frame.to_string(), detail, started_ms: now_ms, thread };
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).insert(id, (call, false));
        Running { calls: self, id }
    }

    /// INF-ASK-WAIT-1: runs `f`, a wait on purpose (a tool that blocks until a person answers), with the calls of the
    /// current thread kept out of the hang report; when it returns their clock starts again. Names no tool: any
    /// handler that waits for a human may use it.
    pub fn parked<T>(&self, f: impl FnOnce() -> T) -> T {
        let thread = std::thread::current();
        let me = format!("{} {:?}", thread.name().unwrap_or("unnamed"), thread.id());
        let mark = |parked: bool| {
            let now = crate::sessions::now_ms();
            for (c, told) in self.calls.lock().unwrap_or_else(|p| p.into_inner()).values_mut().filter(|(c, _)| c.thread == me) {
                *told = parked;
                if !parked {
                    c.started_ms = now;
                }
            }
        };
        mark(true);
        let out = f();
        mark(false);
        out
    }

    /// Every call in flight, oldest first.
    pub fn snapshot(&self) -> Vec<Call> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).values().map(|(c, _)| c.clone()).collect()
    }

    /// The calls running for `after_ms` or more that were not reported yet; they are marked reported (one hang, one file).
    pub fn newly_stalled(&self, now_ms: i64, after_ms: i64) -> Vec<Call> {
        let mut calls = self.calls.lock().unwrap_or_else(|p| p.into_inner());
        calls
            .values_mut()
            .filter(|(c, told)| !*told && now_ms - c.started_ms >= after_ms)
            .map(|(c, told)| {
                *told = true;
                c.clone()
            })
            .collect()
    }
}

/// What a frame names, for its in-flight line: the tool and the calling session of a `plugin_tool_call`.
pub fn frame_detail(frame: &str, data: &str) -> String {
    if frame != crate::compose::PLUGIN_TOOL_CALL {
        return String::new();
    }
    let v: Value = serde_json::from_str(data).unwrap_or(Value::Null);
    let mut out = v["name"].as_str().unwrap_or("?").to_string();
    if let Some(s) = v["client"]["sessionId"].as_str().filter(|s| !s.is_empty()) {
        out.push_str(&format!(" session={s}"));
    }
    out
}

/// `limits.health.slowCallMs`: a `plugin_tool_call` that takes longer than this is logged at `info` when it finishes.
pub const SLOW_CALL_KEY: &str = "limits.health.slowCallMs";
/// `limits.health.slowCallMs` default.
pub const SLOW_CALL_MS: u64 = 5000;

/// Whether a frame's replies say it failed: an `error` frame, or a result with `isError: true`.
pub fn replies_failed(replies: &[String]) -> bool {
    replies.iter().any(|r| {
        let v: Value = serde_json::from_str(r).unwrap_or(Value::Null);
        if v["type"].as_str() == Some(crate::wire::ERROR) {
            return true;
        }
        let data: Value = v["data"].as_str().and_then(|d| serde_json::from_str(d).ok()).unwrap_or(Value::Null);
        data["isError"].as_bool() == Some(true)
    })
}

/// LOG-TS-1: the finish line of a `plugin_tool_call`, or `None` when it was quick and ok (only the debug start line then).
pub fn tool_call_finish_line(detail: &str, took_ms: u64, failed: bool, slow_ms: u64) -> Option<String> {
    (failed || took_ms > slow_ms).then(|| {
        let outcome = if failed { "error" } else { "ok" };
        let slow = if took_ms > slow_ms { format!(" (slow, over {SLOW_CALL_KEY}={slow_ms})") } else { String::new() };
        format!("[infantry] tool call {detail} finished in {took_ms} ms: {outcome}{slow}")
    })
}

pub type SettingFn =Arc<dyn Fn(&str) -> Option<Value> + Send + Sync>;
pub type NoticeFn = Arc<dyn Fn(&str, &str) + Send + Sync>;
pub type RestartFn = Arc<dyn Fn() + Send + Sync>;

/// The in-flight table and the watchdog's wiring (settings, owner notice, restart), set once by the composition root and
/// the program. Unset: the defaults, no notice, no restart.
#[derive(Default)]
pub struct HangWatch {
    pub inflight: InFlight,
    settings: OnceLock<SettingFn>,
    notice: OnceLock<NoticeFn>,
    restart: OnceLock<RestartFn>,
}

fn number(v: Option<Value>) -> Option<u64> {
    v.and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
}

fn flag(v: Option<Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => b,
        Some(Value::String(s)) => matches!(s.trim().to_lowercase().as_str(), "true" | "on" | "1" | "yes"),
        _ => false,
    }
}

impl HangWatch {
    pub fn set_settings(&self, f: SettingFn) {
        let _ = self.settings.set(f);
    }
    pub fn set_notice(&self, f: NoticeFn) {
        let _ = self.notice.set(f);
    }
    pub fn set_restart(&self, f: RestartFn) {
        let _ = self.restart.set(f);
    }

    fn setting(&self, key: &str) -> Option<Value> {
        self.settings.get().and_then(|f| f(key))
    }

    /// `limits.health.hangAfterSec` (0 = off).
    pub fn after(&self) -> Duration {
        Duration::from_secs(number(self.setting(HANG_AFTER_KEY)).unwrap_or(HANG_AFTER_SEC))
    }

    pub fn check_every(&self) -> Duration {
        Duration::from_secs(number(self.setting(HANG_CHECK_KEY)).filter(|n| *n > 0).unwrap_or(HANG_CHECK_SEC))
    }

    /// `limits.health.stopBoundSec`: how long each step of a stop may take.
    pub fn stop_bound(&self) -> Duration {
        Duration::from_secs(number(self.setting(STOP_BOUND_KEY)).filter(|n| *n > 0).unwrap_or(STOP_BOUND_SEC))
    }

    /// LOG-TS-1: `log.level` (default `info`) takes effect within one watchdog round.
    pub fn apply_log_level(&self) {
        let level = self.setting(infantry_core::log::LEVEL_KEY).and_then(|v| v.as_str().and_then(infantry_core::log::Level::parse));
        infantry_core::log::set_level(level.unwrap_or(infantry_core::log::Level::Info));
    }

    /// `limits.health.slowCallMs`.
    pub fn slow_call_ms(&self) -> u64 {
        number(self.setting(SLOW_CALL_KEY)).unwrap_or(SLOW_CALL_MS)
    }

    fn files_kept(&self) -> usize {
        number(self.setting(HANG_FILES_KEY)).filter(|n| *n > 0).map(|n| n as usize).unwrap_or(HANG_FILES_KEEP)
    }

    /// One round: the calls that became hangs since the last round are written, journaled, logged and raised. Returns the
    /// hang file written, if any.
    pub fn check(&self, health: &crate::health::Health, build: &str, runtime: Option<&tokio::runtime::Handle>, now_ms: i64) -> Option<PathBuf> {
        let after = self.after();
        if after.is_zero() {
            return None;
        }
        let stalled = self.inflight.newly_stalled(now_ms, after.as_millis() as i64);
        if stalled.is_empty() {
            return None;
        }
        let all = self.inflight.snapshot();
        let body = hang_text(&stalled, &all, after, build, runtime, now_ms);
        let path = write_hang_file(&health.state_dir.join(crate::health::DIR), now_ms, &body, self.files_kept());
        let what: Vec<String> = stalled.iter().map(|c| if c.detail.is_empty() { c.frame.clone() } else { format!("{} {}", c.frame, c.detail) }).collect();
        let shown = path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "(the hang file could not be written)".into());
        infantry_core::ilog!(warn, "[infantry] HANG: {} running longer than {} s: {}; details in {shown}", what.len(), after.as_secs(), what.join("; "));
        health.journal.record("hang", Some(&what.join("; ")), Some(&shown));
        if let Some(n) = self.notice.get() {
            n("Infantry AI is stuck on a request", &format!("{} has run longer than {} s. Details: {shown}", what.join("; "), after.as_secs()));
        }
        if flag(self.setting(HANG_RESTART_KEY)) {
            if let Some(r) = self.restart.get() {
                infantry_core::ilog!(warn, "[infantry] HANG: {HANG_RESTART_KEY} is on: stopping cleanly so the app starts the daemon again");
                health.journal.record("hang_restart", None, Some(&shown));
                r();
            }
        }
        path
    }
}

/// The hang file's text: when, the threshold, the stalled calls, every call in flight and the runtime's counts.
pub fn hang_text(stalled: &[Call], all: &[Call], after: Duration, build: &str, runtime: Option<&tokio::runtime::Handle>, now_ms: i64) -> String {
    let line = |c: &Call| {
        let detail = if c.detail.is_empty() { String::new() } else { format!(" {}", c.detail) };
        format!("  #{} {}{detail}: running {:.1} s on thread {}", c.id, c.frame, (now_ms - c.started_ms) as f64 / 1000.0, c.thread)
    };
    let mut out = format!("hang at {now_ms} (ms since epoch)\npid {}\nbuild {build}\nthreshold {HANG_AFTER_KEY} = {} s\n\n", std::process::id(), after.as_secs());
    out.push_str(&format!("stalled calls ({}):\n", stalled.len()));
    for c in stalled {
        out.push_str(&line(c));
        out.push('\n');
    }
    out.push_str(&format!("\nevery call in flight ({}):\n", all.len()));
    for c in all {
        out.push_str(&line(c));
        out.push('\n');
    }
    if let Some(h) = runtime {
        let m = h.metrics();
        out.push_str(&format!("\nruntime: {} worker threads, {} tasks alive, {} tasks queued\n", m.num_workers(), m.num_alive_tasks(), m.global_queue_depth()));
    }
    out.push_str(
        "\nThe stacks of the stalled threads are not readable from inside the process. While it hangs, a dump shows them: \
         procdump -ma <pid> (Windows) or gdb -p <pid> -batch -ex \"thread apply all bt\" (Linux).\n",
    );
    out
}

/// Writes `hang-<ms>-pid<pid>.txt` and deletes the oldest files past `keep`. Never panics.
pub fn write_hang_file(health_dir: &Path, at: i64, body: &str, keep: usize) -> Option<PathBuf> {
    let dir = health_dir.join(HANGS_DIR);
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("hang-{at:015}-pid{}.txt", std::process::id()));
    std::fs::write(&path, body).ok()?;
    let mut files = hang_files(health_dir);
    while files.len() > keep.max(1) {
        let _ = std::fs::remove_file(files.remove(0));
    }
    Some(path)
}

/// The hang files, oldest first.
pub fn hang_files(health_dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(health_dir.join(HANGS_DIR))
        .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("hang-"))).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// The watchdog thread of a serving daemon; it ends when `stop` is set or the daemon is gone.
pub fn spawn_watch(daemon: &Arc<crate::sessions::Daemon>, build: &'static str, stop: Arc<std::sync::atomic::AtomicBool>) {
    let weak = Arc::downgrade(daemon);
    let runtime = tokio::runtime::Handle::try_current().ok();
    let spawned = std::thread::Builder::new().name("infantry-hang-watch".into()).spawn(move || loop {
        let every = match weak.upgrade() {
            Some(d) => {
                d.health.hangs.apply_log_level();
                d.health.hangs.check_every()
            }
            None => return,
        };
        let mut slept = Duration::ZERO;
        while slept < every {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(WATCH_SLICE_MS));
            slept += Duration::from_millis(WATCH_SLICE_MS);
        }
        let Some(d) = weak.upgrade() else { return };
        d.health.hangs.check(&d.health, build, runtime.as_ref(), crate::sessions::now_ms());
    });
    if let Err(e) = spawned {
        infantry_core::ilog!(warn, "[infantry] WARNING: the hang watchdog did not start ({e}); hangs are not detected");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_or_failed_tool_call_gets_a_finish_line_and_a_quick_ok_one_does_not() {
        assert_eq!(tool_call_finish_line("infantry_board session=s1", 120, false, SLOW_CALL_MS), None);
        let slow = tool_call_finish_line("infantry_board session=s1", 7200, false, SLOW_CALL_MS).unwrap();
        assert_eq!(slow, "[infantry] tool call infantry_board session=s1 finished in 7200 ms: ok (slow, over limits.health.slowCallMs=5000)");
        let failed = tool_call_finish_line("infantry_x", 3, true, SLOW_CALL_MS).unwrap();
        assert_eq!(failed, "[infantry] tool call infantry_x finished in 3 ms: error");
    }

    #[test]
    fn replies_failed_reads_is_error_and_error_frames() {
        let ok = serde_json::json!({"type": "plugin_tool_result", "data": "{\"text\":\"t\",\"isError\":false}"}).to_string();
        let bad = serde_json::json!({"type": "plugin_tool_result", "data": "{\"text\":\"t\",\"isError\":true}"}).to_string();
        let err = serde_json::json!({"type": crate::wire::ERROR, "data": "nope"}).to_string();
        assert!(!replies_failed(&[ok.clone()]));
        assert!(replies_failed(&[ok, bad]));
        assert!(replies_failed(&[err]));
    }

    #[test]
    fn slow_call_ms_reads_the_setting() {
        let w = HangWatch::default();
        assert_eq!(w.slow_call_ms(), SLOW_CALL_MS);
        w.set_settings(Arc::new(|k| (k == SLOW_CALL_KEY).then(|| serde_json::json!("250"))));
        assert_eq!(w.slow_call_ms(), 250);
    }

    #[test]
    fn a_call_past_the_threshold_is_reported_once_and_leaves_when_it_ends() {
        let f = InFlight::default();
        let slow = f.begin("plugin_tool_call", "infantry_ticket_close session=s1".into(), 1_000);
        {
            let _quick = f.begin("ticket_list", String::new(), 60_000);
            assert_eq!(f.snapshot().len(), 2);
            let stalled = f.newly_stalled(62_000, 60_000);
            assert_eq!(stalled.iter().map(|c| c.frame.as_str()).collect::<Vec<_>>(), vec!["plugin_tool_call"]);
            assert!(f.newly_stalled(63_000, 60_000).is_empty(), "one hang is reported once");
        }
        assert_eq!(f.snapshot().len(), 1, "an ended call leaves");
        drop(slow);
        assert!(f.snapshot().is_empty());
    }

    #[test]
    fn a_tool_call_names_its_tool_and_session() {
        let d = frame_detail("plugin_tool_call", r#"{"name":"infantry_health","arguments":{},"client":{"sessionId":"abc"}}"#);
        assert_eq!(d, "infantry_health session=abc");
        assert_eq!(frame_detail("ticket_move", "{}"), "");
    }

    #[test]
    fn hang_files_are_kept_to_the_limit() {
        let d = std::env::temp_dir().join(format!("infantry-hang-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for at in 1..=4 {
            write_hang_file(&d, at, "x", 2).unwrap();
        }
        let left: Vec<String> = hang_files(&d).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(left.len(), 2);
        assert!(left[0].starts_with("hang-000000000000003"), "{left:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
