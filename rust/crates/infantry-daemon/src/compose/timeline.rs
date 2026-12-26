// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! SCRIPT-VIS-1: the automation timeline in a session's chat. The script run log's records and each session's stats item
//! (turns saved, wakes by reason) go out as `timeline_item`; `timeline_list` `"<sessionId>"?` answers `timeline_items`;
//! every turn a session starts is recorded as a wake with its reason (Kotlin's `session.woken`).
use crate::sessions::SessionObserver;
use infantry_core::bus::EventBus;
use infantry_core::frames::{Envelope, FrameCtx, FrameUnit, Refusal};
use infantry_protocol::frames as f;
use infantry_protocol::session::SessionRecord;
use infantry_scripting::runlog::ScriptRunLog;
use serde_json::Value;
use std::sync::Arc;

/// The most items one `timeline_list` answers.
pub const LIST_MAX: usize = 1000;

/// Pushes the run log's records and stats items to every client.
pub fn wire(run_log: &ScriptRunLog, bus: &EventBus) {
    let b = bus.clone();
    run_log.set_on_record(Arc::new(move |r| {
        if let Some(j) = r.timeline_json() {
            let _ = b.publish(Envelope::new(f::TIMELINE_ITEM, j.to_string()));
        }
    }));
    let b = bus.clone();
    run_log.set_on_stats(Arc::new(move |item: &Value| {
        b.publish(Envelope::new(f::TIMELINE_ITEM, item.to_string()));
    }));
}

/// `limits.buildCard.lines`: how many of a build's last console lines its chat card keeps (0 turns the cards off).
pub const BUILD_LINES_SETTING: &str = "limits.buildCard.lines";
pub const BUILD_LINES_DEFAULT: u64 = 60;
const BUILD_LINE_CHARS: usize = 400;
const BUILD_LABEL_CHARS: usize = 80;

pub struct TimelineUnit {
    pub run_log: Arc<ScriptRunLog>,
    pub bus: EventBus,
    pub build_lines: Arc<dyn Fn() -> usize + Send + Sync>,
}

/// BUILD-CARD-1: one console line with anything that looks like a secret value taken out. Never show secret values.
pub fn scrub(line: &str) -> String {
    use regex::Regex;
    use std::sync::OnceLock;
    static RES: OnceLock<[Regex; 4]> = OnceLock::new();
    let re = RES.get_or_init(|| {
        [
            Regex::new(r"([a-zA-Z][a-zA-Z0-9+.-]*://)[^/@\s]*@").unwrap(),
            Regex::new(r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}").unwrap(),
            Regex::new(r"(?i)\b([A-Za-z0-9_.-]*(?:token|secret|password|passwd|apikey|api_key|api-key|authorization|credential)[A-Za-z0-9_.-]*)(\s*[=:]\s*)\S+").unwrap(),
            Regex::new(r"\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,})").unwrap(),
        ]
    });
    let s = re[0].replace_all(line, "$1");
    let s = re[1].replace_all(&s, "$1 ***");
    let s = re[2].replace_all(&s, "$1$2***");
    let s = re[3].replace_all(&s, "***");
    s.chars().take(BUILD_LINE_CHARS).collect()
}

impl TimelineUnit {
    /// The chat card of one `build_event` (`{id,label,state,startedAt,elapsedMs,exit?,lines[]}`) for [session], or None when cards are off.
    pub fn build_card(&self, session: &str, d: &Value) -> Option<(Value, bool)> {
        let keep = (self.build_lines)();
        if keep == 0 {
            return None;
        }
        let id = d["id"].as_str().filter(|s| !s.is_empty())?;
        let label: String = d["label"].as_str().unwrap_or("build").chars().take(BUILD_LABEL_CHARS).collect();
        let state = match d["state"].as_str() {
            Some("passed") => "passed",
            Some("failed") => "failed",
            _ => "running",
        };
        let started = d["startedAt"].as_u64().unwrap_or(0);
        let elapsed = d["elapsedMs"].as_u64().unwrap_or(0);
        let exit = d["exit"].as_i64().filter(|c| *c != 0 && state == "failed");
        let lines: Vec<String> = d["lines"].as_array().map(|a| a.iter().filter_map(|l| l.as_str()).map(scrub).collect()).unwrap_or_default();
        let lines: Vec<String> = lines[lines.len().saturating_sub(keep)..].to_vec();
        let text = format!("BUILD · {label} · {state}{} · {}s", exit.map(|c| format!(" (exit {c})")).unwrap_or_default(), elapsed / 1000);
        let level = match state { "passed" => "ok", "failed" => "fail", _ => "info" };
        let details = if lines.is_empty() { vec!["(no output yet)".to_string()] } else { lines };
        let item = serde_json::json!({
            "id": format!("build-{id}"), "sessionId": session, "at": started, "source": "automation",
            "label": format!("BUILD · {label}"), "text": text, "details": details, "ok": state != "failed",
            "meta": { "level": level, "state": state, "durationMs": elapsed.to_string() },
        });
        Some((item, state != "running"))
    }
}

impl FrameUnit for TimelineUnit {
    fn name(&self) -> &'static str {
        "timeline"
    }

    fn frames(&self) -> &'static [&'static str] {
        &[f::TIMELINE_LIST, f::BUILD_EVENT]
    }

    fn handle(&self, env: &Envelope, _ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        if env.r#type == f::BUILD_EVENT {
            let session = env.session_id.clone().filter(|s| !s.trim().is_empty()).ok_or_else(|| Refusal::new(f::BUILD_EVENT, "build_event needs the frame's sessionId"))?;
            let d: Value = serde_json::from_str(&env.data).map_err(|e| Refusal::new(f::BUILD_EVENT, format!("bad build_event: {e}")))?;
            if let Some((item, finished)) = self.build_card(&session, &d) {
                // A running card only goes to the clients (the same id replaces it); the finished one is also kept for reloads.
                if finished {
                    self.run_log.post_note(item);
                } else {
                    self.bus.publish(Envelope::new(f::TIMELINE_ITEM, item.to_string()));
                }
            }
            let mut ack = Envelope::new(f::BUILD_EVENT, "ok");
            ack.session_id = env.session_id.clone();
            ack.request_id = env.request_id.clone();
            return Ok(vec![ack]);
        }
        let wanted = env.data.trim().trim_matches('"').to_string();
        let items: Vec<Value> = self
            .run_log
            .timeline_items(LIST_MAX)
            .into_iter()
            .filter(|i| wanted.is_empty() || i["sessionId"].as_str() == Some(wanted.as_str()))
            .collect();
        let mut out = Envelope::new(f::TIMELINE_ITEMS, Value::Array(items).to_string());
        out.session_id = env.session_id.clone();
        out.request_id = env.request_id.clone();
        Ok(vec![out])
    }
}

/// Why a turn woke its session: `mail` for a mail delivery, `agent` for a worker / spawned session, else `owner`.
pub fn wake_reason(rec: &SessionRecord, text: &str) -> &'static str {
    let t = text.trim_start();
    if t.starts_with("NEW MAIL") || t.starts_with("[COMMS") {
        "mail"
    } else if rec.ticket_id.is_some() || rec.spawner_session_id.is_some() {
        "agent"
    } else {
        "owner"
    }
}

pub struct WakeObserver {
    pub run_log: Arc<ScriptRunLog>,
}

impl SessionObserver for WakeObserver {
    fn on_turn(&self, rec: &SessionRecord, text: &str) {
        self.run_log.wake(&rec.id, wake_reason(rec, text), None, rec.project_id.as_deref());
    }
}
