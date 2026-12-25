// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! Background tasks of an agent CLI (a `run_in_background` Bash, a Monitor, a background subagent) that keep running
//! after the turn ends. ONE tracker, fed by [`crate::driver::HarnessDriver`] with every harness's neutral events, so a
//! harness only has to report the facts: a tool started with a background input, its result naming the task, and the
//! CLI's task notice ([`HarnessEvent::TaskNotice`]) when the task ends.
//!
//! A task also ends (INFANTRY BUG 3d496b35, "19 background") when the agent stops it itself (`KillShell` / `KillBash` /
//! `TaskStop` naming its id), when a read of its output (`BashOutput` / `TaskOutput`) reports a final `<status>`, and when
//! the CLI process exits ([`BackgroundTracker::drain`]: the runner kills the process tree, so its tasks go with it).
//! Anything with no signal at all is bounded by the daemon's sweep (`session.backgroundMaxMinutes`), never counted forever.
//!
//! Which harnesses expose it: **claude** (both modes: the headless stream and the interactive transcript carry the tool
//! use, its result and the `<task-notification>` record). codex, opencode and pi report no background-task facts, so
//! their tracker stays empty (the child process tree is the only fallback, not wired here).

use crate::HarnessEvent;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// One background task, as the owner sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTask {
    pub id: String,
    /// The command or description the agent gave it.
    pub label: String,
    pub started_at: i64,
}

/// What a fed event changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundChange {
    Started(BackgroundTask),
    /// `status` is the CLI's word (`completed`, `failed`, `killed`, `stopped`); `ran_ms` the time it ran.
    Finished { task: BackgroundTask, status: String, exit_code: Option<i32>, ran_ms: i64 },
}

#[derive(Debug, Default)]
pub struct BackgroundTracker {
    /// Tool call id -> label, for a background tool call whose result has not come yet.
    pending: HashMap<String, String>,
    running: Vec<BackgroundTask>,
    /// Task ids whose end was seen: an end that arrives before the start (out of order) must not leave a ghost.
    ended: HashSet<String>,
    /// Task id -> the time it expires (a Monitor states "expires in 30m"); the CLI sends no notice for that end.
    expires: HashMap<String, i64>,
    /// Tool call id -> the task id a stop (`KillShell`, `TaskStop`) or an output read (`BashOutput`, `TaskOutput`) names.
    probes: HashMap<String, (Probe, String)>,
}

/// A tool call that names a running task: a stop ends it once it succeeds; a read ends it when it reports a final status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    Stop,
    Read,
}

/// The CLI's tools that stop a background task, and the ones that read its output (old and new names).
const STOP_TOOLS: &[&str] = &["KillShell", "KillBash", "TaskStop"];
const READ_TOOLS: &[&str] = &["BashOutput", "TaskOutput"];
/// The input keys those tools name the task by.
const TASK_KEYS: &[&str] = &["shell_id", "bash_id", "task_id"];
/// The statuses a read reports for a task that no longer runs.
const FINAL_STATUSES: &[&str] = &["completed", "failed", "killed", "stopped", "error", "cancelled"];

impl BackgroundTracker {
    pub fn running(&self) -> &[BackgroundTask] {
        &self.running
    }

    pub fn count(&self) -> usize {
        self.running.len()
    }

    /// The CLI process ended: every task it ran ends with it (the runner releases the whole process tree). Returns one
    /// `Finished` per task that was running, with `status` as the reason; the tracker is empty afterwards.
    pub fn drain(&mut self, now: i64, status: &str) -> Vec<BackgroundChange> {
        let out = std::mem::take(&mut self.running)
            .into_iter()
            .map(|task| {
                let ran_ms = (now - task.started_at).max(0);
                BackgroundChange::Finished { task, status: status.to_string(), exit_code: None, ran_ms }
            })
            .collect();
        *self = BackgroundTracker::default();
        out
    }

    /// Ends one running task (no change when it is not running).
    fn finish(&mut self, id: &str, status: String, exit_code: Option<i32>, now: i64) -> Option<BackgroundChange> {
        let at = self.running.iter().position(|t| t.id == id)?;
        let task = self.running.remove(at);
        self.expires.remove(id);
        let ran_ms = (now - task.started_at).max(0);
        Some(BackgroundChange::Finished { task, status, exit_code, ran_ms })
    }

    /// Drops the tasks whose stated expiry has passed (STUCK-RUNNING-1: a Monitor that expired must not stay a ghost).
    pub fn expire(&mut self, now: i64) -> Vec<BackgroundChange> {
        let due: Vec<String> = self.expires.iter().filter(|(_, at)| **at <= now).map(|(id, _)| id.clone()).collect();
        let mut out = Vec::new();
        for id in due {
            self.expires.remove(&id);
            if let Some(at) = self.running.iter().position(|t| t.id == id) {
                let task = self.running.remove(at);
                let ran_ms = (now - task.started_at).max(0);
                out.push(BackgroundChange::Finished { task, status: "expired".into(), exit_code: None, ran_ms });
            }
        }
        out
    }

    /// Feeds one event; returns the changes it caused (usually none).
    pub fn observe(&mut self, ev: &HarnessEvent, now: i64) -> Vec<BackgroundChange> {
        match ev {
            HarnessEvent::ToolStarted { id, name, input } => {
                if let Some(label) = background_label(name, input) {
                    self.pending.insert(id.clone(), label);
                } else if let Some(probe) = probe_of(name, input) {
                    self.probes.insert(id.clone(), probe);
                }
                Vec::new()
            }
            HarnessEvent::ToolFinished { id, output, ok, .. } if self.probes.contains_key(id) => {
                let (probe, task_id) = self.probes.remove(id).expect("checked above");
                let end = match probe {
                    Probe::Stop if *ok => Some(("killed".to_string(), None)),
                    Probe::Read => final_status_in(output),
                    Probe::Stop => None,
                };
                match end {
                    Some((status, exit_code)) => match self.finish(&task_id, status, exit_code, now) {
                        Some(c) => vec![c],
                        None => {
                            self.ended.insert(task_id);
                            Vec::new()
                        }
                    },
                    None => Vec::new(),
                }
            }
            HarnessEvent::ToolFinished { id, output, ok, .. } => {
                let Some(label) = self.pending.remove(id) else { return Vec::new() };
                if !ok {
                    return Vec::new();
                }
                let task_id = task_id_in(output).unwrap_or_else(|| id.clone());
                if self.ended.remove(&task_id) || self.running.iter().any(|t| t.id == task_id) {
                    return Vec::new();
                }
                if let Some(ms) = expiry_in(output) {
                    self.expires.insert(task_id.clone(), now + ms);
                }
                let task = BackgroundTask { id: task_id, label, started_at: now };
                self.running.push(task.clone());
                vec![BackgroundChange::Started(task)]
            }
            HarnessEvent::TaskNotice { ids, status, exit_code } => {
                let mut out = Vec::new();
                for id in ids.iter().filter(|i| !i.starts_with("__orphan")) {
                    match self.finish(id, status.clone(), *exit_code, now) {
                        Some(c) => out.push(c),
                        None => {
                            self.ended.insert(id.clone());
                        }
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    }
}

/// The label of a tool call that runs in the background, None for any other call.
fn background_label(name: &str, input: &str) -> Option<String> {
    let v: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let flag = v.get("run_in_background").and_then(Value::as_bool).unwrap_or(false);
    if !flag && name != "Monitor" {
        return None;
    }
    let pick = |k: &str| v.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let label = pick("description").or_else(|| pick("command")).or_else(|| pick("prompt")).unwrap_or(name);
    Some(label.chars().take(120).collect())
}

/// A call that stops or reads a background task, with the task id its input names (None for any other call).
fn probe_of(name: &str, input: &str) -> Option<(Probe, String)> {
    let probe = if STOP_TOOLS.contains(&name) {
        Probe::Stop
    } else if READ_TOOLS.contains(&name) {
        Probe::Read
    } else {
        return None;
    };
    let v: Value = serde_json::from_str(input).ok()?;
    let id = TASK_KEYS.iter().find_map(|k| v.get(*k).and_then(Value::as_str)).map(str::trim).filter(|s| !s.is_empty())?;
    Some((probe, id.to_string()))
}

/// The final status an output read reports (`<status>completed</status>`, `<exit_code>0</exit_code>`); None while the
/// task still runs or when the read states no status.
fn final_status_in(output: &str) -> Option<(String, Option<i32>)> {
    let tag = |name: &str| -> Option<String> {
        let (open, close) = (format!("<{name}>"), format!("</{name}>"));
        let at = output.find(&open)? + open.len();
        let end = output[at..].find(&close)?;
        Some(output[at..at + end].trim().to_string())
    };
    let status = tag("status")?.to_ascii_lowercase();
    if !FINAL_STATUSES.contains(&status.as_str()) {
        return None;
    }
    Some((status, tag("exit_code").and_then(|c| c.parse().ok())))
}

/// The task id a background tool's result names: a Bash "... running in background with ID: b1abc. ...",
/// a "task_id: x" line, or a Monitor "Monitor started (task bbshdwne2, expires in 30m ...)".
fn task_id_in(output: &str) -> Option<String> {
    let at = ["with ID:", "task_id:", "(task "].iter().find_map(|m| output.find(m).map(|i| i + m.len()))?;
    let id: String = output[at..].trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    Some(id).filter(|s| !s.is_empty())
}

/// The lifetime a result states, in ms: "expires in 30m" / "45s" / "2h" (None when it states none).
fn expiry_in(output: &str) -> Option<i64> {
    let at = output.find("expires in ")? + "expires in ".len();
    let rest = &output[at..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let n: i64 = digits.parse().ok()?;
    let unit = match rest[digits.len()..].chars().next()? {
        's' => 1_000,
        'm' => 60_000,
        'h' => 3_600_000,
        _ => return None,
    };
    Some(n * unit)
}

/// "turn ended, 2 background tasks still running: a, b" (None when nothing runs).
pub fn turn_end_summary(tasks: &[BackgroundTask]) -> Option<String> {
    if tasks.is_empty() {
        return None;
    }
    let n = tasks.len();
    let names: Vec<&str> = tasks.iter().map(|t| t.label.as_str()).collect();
    Some(format!("turn ended, {n} background task{} still running: {}", if n == 1 { "" } else { "s" }, names.join("; ")))
}

pub fn started_line(task: &BackgroundTask) -> String {
    format!("started background: {}", task.label)
}

/// "background finished: <label>, exit 0, 4m12s".
pub fn finished_line(task: &BackgroundTask, status: &str, exit_code: Option<i32>, ran_ms: i64) -> String {
    let secs = ran_ms / 1000;
    let took = if secs >= 60 { format!("{}m{:02}s", secs / 60, secs % 60) } else { format!("{secs}s") };
    let exit = match exit_code {
        Some(c) => format!("exit {c}"),
        None => status.to_string(),
    };
    format!("background finished: {}, {exit}, {took}", task.label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(id: &str, input: &str) -> HarnessEvent {
        HarnessEvent::ToolStarted { id: id.into(), name: "Bash".into(), input: input.into() }
    }
    fn result(id: &str, out: &str) -> HarnessEvent {
        HarnessEvent::ToolFinished { id: id.into(), output: out.into(), exit_code: None, ok: true }
    }
    fn notice(ids: &[&str], status: &str) -> HarnessEvent {
        HarnessEvent::TaskNotice { ids: ids.iter().map(|s| s.to_string()).collect(), status: status.into(), exit_code: Some(0) }
    }
    const SLEEP: &str = r#"{"command":"sleep 60","description":"nap","run_in_background":true}"#;

    #[test]
    fn a_background_call_counts_from_its_result_until_its_notice() {
        let mut t = BackgroundTracker::default();
        assert!(t.observe(&start("u1", SLEEP), 1000).is_empty());
        let c = t.observe(&result("u1", "Command running in background with ID: b1x. Output is being written to"), 2000);
        assert!(matches!(&c[0], BackgroundChange::Started(k) if k.id == "b1x" && k.label == "nap"));
        assert_eq!(t.count(), 1);
        let c = t.observe(&notice(&["b1x"], "completed"), 5000);
        assert!(matches!(&c[0], BackgroundChange::Finished { ran_ms: 3000, .. }));
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn a_monitor_counts_under_its_task_id_until_its_notice() {
        let mut t = BackgroundTracker::default();
        let mon = HarnessEvent::ToolStarted { id: "toolu_01V8".into(), name: "Monitor".into(), input: r#"{"command":"until grep -q NEVER /tmp/x; do sleep 5; done"}"#.into() };
        t.observe(&mon, 0);
        let c = t.observe(&result("toolu_01V8", "Monitor started (task bbshdwne2, expires in 30m). You will be notified"), 1);
        assert!(matches!(&c[0], BackgroundChange::Started(k) if k.id == "bbshdwne2"));
        t.observe(&notice(&["bbshdwne2"], "stopped"), 2);
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn a_monitor_leaves_at_its_stated_expiry() {
        let mut t = BackgroundTracker::default();
        let mon = HarnessEvent::ToolStarted { id: "toolu_m".into(), name: "Monitor".into(), input: r#"{"command":"sleep 9"}"#.into() };
        t.observe(&mon, 0);
        t.observe(&result("toolu_m", "Monitor started (task m1, expires in 30m). You will be notified"), 1_000);
        assert!(t.expire(1_000 + 29 * 60_000).is_empty());
        assert_eq!(t.count(), 1);
        let c = t.expire(1_000 + 30 * 60_000);
        assert!(matches!(&c[0], BackgroundChange::Finished { task, status, .. } if task.id == "m1" && status == "expired"));
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn expiry_units_parse() {
        assert_eq!(expiry_in("(task x, expires in 45s)"), Some(45_000));
        assert_eq!(expiry_in("expires in 2h"), Some(7_200_000));
        assert_eq!(expiry_in("running in background with ID: b1"), None);
    }

    #[test]
    fn a_foreground_call_is_not_a_task() {
        let mut t = BackgroundTracker::default();
        t.observe(&start("u1", r#"{"command":"ls"}"#), 0);
        assert!(t.observe(&result("u1", "ok"), 1).is_empty());
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn a_notice_before_the_start_leaves_no_ghost() {
        let mut t = BackgroundTracker::default();
        assert!(t.observe(&notice(&["b9"], "completed"), 10).is_empty());
        t.observe(&start("u2", SLEEP), 11);
        assert!(t.observe(&result("u2", "running in background with ID: b9"), 12).is_empty());
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn two_tasks_end_in_any_order_and_a_resume_notice_stops_the_rest() {
        let mut t = BackgroundTracker::default();
        for (u, b) in [("u1", "b1"), ("u2", "b2"), ("u3", "b3")] {
            t.observe(&start(u, SLEEP), 0);
            t.observe(&result(u, &format!("with ID: {b}")), 0);
        }
        assert_eq!(t.count(), 3);
        t.observe(&notice(&["b2"], "completed"), 5);
        assert_eq!(t.count(), 2);
        let c = t.observe(&notice(&["b1", "b3", "__orphan_summary__:shell"], "stopped"), 9);
        assert_eq!(c.len(), 2);
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn a_failed_start_and_a_repeated_notice_change_nothing() {
        let mut t = BackgroundTracker::default();
        t.observe(&start("u1", SLEEP), 0);
        assert!(t.observe(&HarnessEvent::ToolFinished { id: "u1".into(), output: "boom".into(), exit_code: None, ok: false }, 1).is_empty());
        t.observe(&start("u2", SLEEP), 0);
        t.observe(&result("u2", "with ID: b1"), 0);
        t.observe(&notice(&["b1"], "completed"), 1);
        assert!(t.observe(&notice(&["b1"], "completed"), 2).is_empty());
    }

    fn tool(id: &str, name: &str, input: &str) -> HarnessEvent {
        HarnessEvent::ToolStarted { id: id.into(), name: name.into(), input: input.into() }
    }
    fn running(t: &mut BackgroundTracker, u: &str, b: &str) {
        t.observe(&start(u, SLEEP), 0);
        t.observe(&result(u, &format!("Command running in background with ID: {b}. Output is being written to")), 0);
    }

    #[test]
    fn a_stop_the_agent_makes_ends_the_task_it_names() {
        let mut t = BackgroundTracker::default();
        running(&mut t, "u1", "b1");
        running(&mut t, "u2", "b2");
        t.observe(&tool("k1", "KillShell", r#"{"shell_id":"b1"}"#), 1);
        let c = t.observe(&result("k1", r#"{"message":"Successfully killed shell: b1 (sleep 60)","shell_id":"b1"}"#), 2);
        assert!(matches!(&c[0], BackgroundChange::Finished { task, status, .. } if task.id == "b1" && status == "killed"));
        t.observe(&tool("k2", "TaskStop", r#"{"task_id":"b2"}"#), 3);
        t.observe(&result("k2", "stopped"), 4);
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn a_failed_stop_leaves_the_task_running() {
        let mut t = BackgroundTracker::default();
        running(&mut t, "u1", "b1");
        t.observe(&tool("k1", "KillShell", r#"{"shell_id":"b1"}"#), 1);
        t.observe(&HarnessEvent::ToolFinished { id: "k1".into(), output: "no such shell".into(), exit_code: None, ok: false }, 2);
        assert_eq!(t.count(), 1);
    }

    #[test]
    fn an_output_read_with_a_final_status_ends_the_task_and_a_running_one_does_not() {
        let mut t = BackgroundTracker::default();
        running(&mut t, "u1", "b1");
        t.observe(&tool("r1", "BashOutput", r#"{"bash_id":"b1"}"#), 1);
        assert!(t.observe(&result("r1", "<status>running</status>\n\n<stdout>tick</stdout>"), 2).is_empty());
        assert_eq!(t.count(), 1);
        t.observe(&tool("r2", "TaskOutput", r#"{"task_id":"b1","block":false}"#), 3);
        let out = "<retrieval_status>success</retrieval_status>\n\n<task_id>b1</task_id>\n\n<task_type>local_bash</task_type>\n\n<status>completed</status>\n\n<exit_code>0</exit_code>";
        let c = t.observe(&result("r2", out), 4);
        assert!(matches!(&c[0], BackgroundChange::Finished { status, exit_code: Some(0), .. } if status == "completed"));
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn the_cli_exiting_drains_every_task_and_resets_the_tracker() {
        let mut t = BackgroundTracker::default();
        running(&mut t, "u1", "b1");
        running(&mut t, "u2", "b2");
        t.observe(&start("u3", SLEEP), 0);
        let c = t.drain(10, "its CLI exited");
        assert_eq!(c.len(), 2);
        assert!(c.iter().all(|x| matches!(x, BackgroundChange::Finished { status, .. } if status == "its CLI exited")));
        assert_eq!(t.count(), 0);
        // The call that was pending belonged to the old process: its late result starts nothing.
        assert!(t.observe(&result("u3", "with ID: b3"), 11).is_empty());
    }

    #[test]
    fn recorded_stream_json_started_then_task_notification_drops_it() {
        // Recorded from a claude stream-json run: the Bash tool use, its result, the task-notification user record.
        let use_line = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_01A","name":"Bash","input":{"command":"sleep 30","description":"nap","run_in_background":true}}]}}"#;
        let res_line = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_01A","content":"Command running in background with ID: bq7d2x. Output is being written to: /tmp/x.output"}]}}"#;
        let notice_line = r#"{"type":"user","message":{"content":"<task-notification>\n<task-id>bq7d2x</task-id>\n<status>completed</status>\n<summary>Background command \"nap\" completed (exit code 0)</summary>\n</task-notification>"}}"#;
        let v: Value = serde_json::from_str(use_line).unwrap();
        let b = &v["message"]["content"][0];
        let mut t = BackgroundTracker::default();
        t.observe(&HarnessEvent::ToolStarted { id: b["id"].as_str().unwrap().into(), name: b["name"].as_str().unwrap().into(), input: b["input"].to_string() }, 0);
        let v: Value = serde_json::from_str(res_line).unwrap();
        let r = &v["message"]["content"][0];
        t.observe(&result(r["tool_use_id"].as_str().unwrap(), r["content"].as_str().unwrap()), 1);
        assert_eq!(t.count(), 1);
        let v: Value = serde_json::from_str(notice_line).unwrap();
        let text = v["message"]["content"].as_str().unwrap();
        assert!(text.contains("<task-id>bq7d2x</task-id>"));
        t.observe(&notice(&["bq7d2x"], "completed"), 2);
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn the_end_of_turn_summary_names_every_running_task() {
        assert_eq!(turn_end_summary(&[]), None);
        let a = BackgroundTask { id: "a".into(), label: "npm test".into(), started_at: 0 };
        let b = BackgroundTask { id: "b".into(), label: "watch".into(), started_at: 0 };
        assert_eq!(turn_end_summary(std::slice::from_ref(&a)).unwrap(), "turn ended, 1 background task still running: npm test");
        assert_eq!(turn_end_summary(&[a.clone(), b]).unwrap(), "turn ended, 2 background tasks still running: npm test; watch");
        assert_eq!(started_line(&a), "started background: npm test");
        assert_eq!(finished_line(&a, "completed", Some(0), 252_000), "background finished: npm test, exit 0, 4m12s");
    }
}
