// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! RUST-SESS-2: the rest of a session's life beside the turn loop in [`super`].
//!
//! - `session_restart`: the same session, a fresh conversation (the next turn is a first turn).
//! - `session_swap`: another model, effort, harness or role, in place; across harnesses or roles the conversation is
//!   carried into the next first turn as text (HARNESS-CARRY-1).
//! - `session_stats_get`: what the harness reported for this session (prompts, turns, tools, tokens). Nothing is estimated:
//!   a field the harness never reported is null.
//! - the watchdog: WORKING / QUIET / WAITING / STALLED / IDLE on `session.watch`; a silent or stuck session raises an
//!   attention item. It NEVER changes a session's state (no false FAILED for a CLI that is working quietly).
//! - the done-worker reaper: a done ticket's worker is killed and removed once at rest; a waiting, parked or held one
//!   never is.

use super::{now_ms, state_word, Daemon, Entry};
use crate::wire;
use infantry_protocol::agents::{SessionSwap, SessionSwapped, SwapExecutor};
use infantry_protocol::session::{AgentWatch, SessionRecord, SessionState, SessionWaiting, WaitingRequest};
use infantry_protocol::Envelope;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// HARNESS-CARRY-1: the most conversation text a swapped session's first turn carries (the newest part is kept).
pub const CARRY_MAX_CHARS: usize = 60_000;
/// Points kept in a session's stats series (one per model request).
pub const STATS_SERIES_KEPT: usize = 2_000;

/// What the harness reported for one session, accumulated by the daemon (kept in `session-stats/<id>.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stats {
    pub user_prompts: i32,
    pub assistant_turns: i32,
    pub tool_uses: i32,
    /// Calls per tool name.
    pub tools: BTreeMap<String, i32>,
    pub models: Vec<String>,
    /// Whether the harness reported any token usage (else every token field is null).
    pub usage_seen: bool,
    pub first_context_tokens: Option<u64>,
    pub last_context_tokens: Option<u64>,
    pub billed_tokens: u64,
    /// (at, context tokens, cumulative billed tokens).
    pub series: Vec<(i64, u64, u64)>,
    pub first_at: Option<i64>,
    pub last_at: Option<i64>,
    /// Tools called since the last usage report, waiting for the next one to measure what their results added.
    pub pending_tools: Vec<String>,
    /// Context tokens credited per tool: the growth between two requests when exactly one tool ran in between.
    pub tokens_added: BTreeMap<String, u64>,
    /// Growth after steps that ran several tools at once (never split between them).
    pub unattributed_tool_tokens: u64,
}

impl Stats {
    pub(super) fn turn(&mut self, model: Option<&str>) {
        self.user_prompts += 1;
        let now = now_ms();
        self.first_at.get_or_insert(now);
        self.last_at = Some(now);
        if let Some(m) = model.map(str::trim).filter(|m| !m.is_empty()) {
            if !self.models.iter().any(|x| x == m) {
                self.models.push(m.to_string());
            }
        }
    }

    pub(super) fn usage(&mut self, u: crate::harness::TokenUsage) {
        let ctx = u.input + u.cached;
        // Growth since the last request is what the tools called in between added; one tool gets it, several share
        // it unsplit, a shrink (compaction) credits nothing.
        if let (Some(prev), false) = (self.last_context_tokens, self.pending_tools.is_empty()) {
            if ctx > prev {
                if self.pending_tools.len() == 1 {
                    *self.tokens_added.entry(self.pending_tools[0].clone()).or_default() += ctx - prev;
                } else {
                    self.unattributed_tool_tokens += ctx - prev;
                }
            }
        }
        self.pending_tools.clear();
        self.usage_seen = true;
        self.first_context_tokens.get_or_insert(ctx);
        self.last_context_tokens = Some(ctx);
        self.billed_tokens += u.input + u.cached + u.output;
        let now = now_ms();
        self.last_at = Some(now);
        self.series.push((now, ctx, self.billed_tokens));
        if self.series.len() > STATS_SERIES_KEPT {
            self.series.remove(0);
        }
    }

    pub(super) fn tool(&mut self, name: &str) {
        self.tool_uses += 1;
        *self.tools.entry(name.to_string()).or_default() += 1;
        self.pending_tools.push(name.to_string());
    }

    fn path(state_dir: &std::path::Path, id: &str) -> PathBuf {
        state_dir.join("session-stats").join(format!("{id}.json"))
    }

    pub(super) fn load(state_dir: &std::path::Path, id: &str) -> Stats {
        std::fs::read_to_string(Self::path(state_dir, id)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub(super) fn save(&self, state_dir: &std::path::Path, id: &str) {
        let p = Self::path(state_dir, id);
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let tmp = p.with_extension("json.tmp");
        if let Ok(s) = serde_json::to_string(self) {
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }

    pub(super) fn remove(state_dir: &std::path::Path, id: &str) {
        let _ = std::fs::remove_file(Self::path(state_dir, id));
    }
}

/// What the watchdog reads and does outside the session manager (the composition root wires mail and attention).
pub trait WatchPorts: Send + Sync {
    /// Whether the watchdog acts for this project (read every tick).
    fn enabled(&self, _project: Option<&str>) -> bool {
        true
    }
    /// The oldest unanswered item addressed to this session, if any.
    fn pending(&self, _rec: &SessionRecord, _now: i64) -> Option<Pending> {
        None
    }
    /// (`session.stalledMinutes`, `session.hungKillMinutes`) in ms when set; None keeps the [`WatchConfig`] value.
    fn limits(&self) -> (Option<i64>, Option<i64>) {
        (None, None)
    }
    /// The oldest open owner prompt (a tool-approval or question card) this session's CLI waits on, if any.
    fn blocked(&self, _rec: &SessionRecord, _now: i64) -> Option<Pending> {
        None
    }
    /// `session.blockedMinutes` in ms when set; None keeps the [`WatchConfig`] value.
    fn blocked_limit(&self) -> Option<i64> {
        None
    }
    /// Raises one attention item for the owner (kind `stalled`).
    fn raise(&self, rec: &SessionRecord, outcome: &str, detail: &str);
    /// Whether the session's work item (its ticket) is still open, i.e. someone expects the worker to go on.
    fn work_open(&self, _rec: &SessionRecord) -> bool {
        false
    }
    /// `session.idleWorkMinutes` in ms when set (0 = off); None keeps the [`WatchConfig`] value.
    fn idle_work_limit(&self) -> Option<i64> {
        None
    }
    /// `session.backgroundMaxMinutes` in ms when set (0 = off); None keeps the [`WatchConfig`] value.
    fn background_max_limit(&self) -> Option<i64> {
        None
    }
    /// Sends the session one nudge; false = it could not be sent.
    fn nudge(&self, _rec: &SessionRecord, _body: &str) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub key: String,
    pub since: i64,
    pub summary: String,
}

/// The watchdog's thresholds (Kotlin's `WatchdogConfig` defaults).
#[derive(Debug, Clone, Copy)]
pub struct WatchConfig {
    pub poll_ms: u64,
    /// A turn with no output this long is QUIET (attention, never FAILED).
    pub quiet_ms: i64,
    /// A BUSY turn with no output this long marks its child hung: the next turn kills that child (by pid) and starts a
    /// fresh one instead of attaching to it. 0 = never.
    pub hung_kill_ms: i64,
    /// A session at rest with an unanswered item this long is STALLED.
    pub stall_ms: i64,
    /// Between a nudge and the owner's attention item.
    pub nudge_interval_ms: i64,
    /// A BUSY turn blocked on an unanswered prompt (approval or question) this long is BLOCKED (`session.blockedMinutes`).
    pub blocked_ms: i64,
    /// SESSION-GHOST-1 B: a worker at rest whose work is still open, with no turn and no output this long, raises ONE
    /// notice (`session.idleWorkMinutes`, 0 = off). A new turn re-arms it.
    pub idle_work_ms: i64,
    /// INFANTRY BUG 3d496b35: a background task of the agent CLI with no end seen this long is dropped as "probably
    /// ended" (`session.backgroundMaxMinutes`, 0 = off): a task the CLI never reports on is never counted forever.
    pub background_max_ms: i64,
}

impl Default for WatchConfig {
    fn default() -> Self {
        const MIN: i64 = 60_000;
        WatchConfig { poll_ms: 30_000, quiet_ms: 15 * MIN, hung_kill_ms: 30 * MIN, stall_ms: 5 * MIN, nudge_interval_ms: 5 * MIN, blocked_ms: 5 * MIN, idle_work_ms: 20 * MIN, background_max_ms: 240 * MIN }
    }
}

/// One watch episode of a session (reset when its key changes).
#[derive(Debug, Clone, Default)]
pub(super) struct Episode {
    key: String,
    nudges: i32,
    nudged_at: i64,
    raised: bool,
}

enum Act {
    Raise(SessionRecord, String, String),
    Nudge(SessionRecord, String),
}

/// The watch state of one session now (pure: the tests call it).
pub fn evaluate(rec: &SessionRecord, turn_active: bool, turn_started: i64, pending: Option<&Pending>, now: i64, cfg: &WatchConfig) -> (AgentWatch, Option<String>) {
    let activity = rec.last_output_at.unwrap_or(0).max(turn_started).max(rec.last_turn_at.unwrap_or(0));
    let w = |state: &str, p: Option<&Pending>| AgentWatch {
        state: state.into(),
        pending_since: p.map(|p| p.since),
        pending: p.map(|p| p.summary.clone()),
        last_activity_at: activity.max(rec.spawned_at),
        nudges: 0,
    };
    if turn_active {
        let state = if now - activity >= cfg.quiet_ms { "QUIET" } else { "WORKING" };
        return (w(state, pending), Some(format!("run:{}:{}", rec.id, rec.run_count)));
    }
    if rec.state != SessionState::Idle {
        return (w("IDLE", None), None);
    }
    // The agent said it is waiting (an outside event, the owner): shown, never escalated.
    if rec.waiting.is_some() {
        return (w("WAITING", pending), None);
    }
    match pending {
        Some(p) => {
            let state = if now - p.since.max(activity) >= cfg.stall_ms { "STALLED" } else { "WAITING" };
            (w(state, Some(p)), Some(p.key.clone()))
        }
        None => (w("IDLE", None), None),
    }
}

/// A BUSY turn whose CLI waits on an open prompt this long reads BLOCKED (pure: the tests call it). Returns the episode
/// key when it does. The prompt is the generic fact; the card's kind and the board are not named here.
pub fn apply_blocked(watch: &mut AgentWatch, turn_active: bool, blocked: Option<&Pending>, now: i64, cfg: &WatchConfig) -> Option<String> {
    let p = blocked.filter(|p| turn_active && cfg.blocked_ms > 0 && now - p.since >= cfg.blocked_ms)?;
    watch.state = "BLOCKED".into();
    watch.pending_since = Some(p.since);
    watch.pending = Some(p.summary.clone());
    Some(format!("blocked:{}", p.key))
}

/// Minutes a worker has been at rest with no turn and no output, when that is past `idle_work_ms` (pure: the tests call
/// it). None while a turn runs, for a session not at rest, one that said it waits, or when the limit is off.
pub fn idle_work_minutes(rec: &SessionRecord, turn_active: bool, turn_started: i64, now: i64, cfg: &WatchConfig) -> Option<i64> {
    if turn_active || cfg.idle_work_ms <= 0 || rec.state != SessionState::Idle || rec.waiting.is_some() {
        return None;
    }
    let activity = rec.last_output_at.unwrap_or(0).max(turn_started).max(rec.last_turn_at.unwrap_or(0)).max(rec.spawned_at);
    let silent = now - activity;
    (silent >= cfg.idle_work_ms).then_some(silent / 60_000)
}

fn label(r: &SessionRecord) -> String {
    format!("{}/{}", r.role.as_deref().unwrap_or("-"), r.agent_id.clone().unwrap_or_else(|| r.id.chars().take(8).collect()))
}

impl Daemon {
    /// `waiting` `{op: on|off|get, reason?, minutes?}`: flags the session "active but waiting" (or clears it); `get`
    /// reads. Returns the flag now in force (`None` = not waiting). `on` needs a reason and 1..=`WAITING_MAX_MINUTES`.
    pub fn waiting(self: &Arc<Self>, sid: &str, req: &WaitingRequest) -> Result<Option<SessionWaiting>, String> {
        let entry = self.find(sid).ok_or_else(|| format!("unknown session '{sid}'"))?;
        let mut e = entry.lock().unwrap();
        match req.op.as_str() {
            "get" => Ok(e.rec.waiting.clone()),
            "off" => {
                if let Some(w) = e.rec.waiting.take() {
                    self.named_event("session.waiting_off", serde_json::json!({"sessionId": e.rec.id, "projectId": e.rec.project_id, "reason": w.reason, "why": "off"}));
                    self.push(&mut e);
                }
                Ok(None)
            }
            "on" => {
                let reason: String = req.reason.as_deref().unwrap_or("").trim().chars().take(WAITING_REASON_CHARS).collect();
                if reason.is_empty() {
                    return Err("waiting on needs a reason (what you are waiting for)".into());
                }
                let minutes = req.minutes.map(i64::from).unwrap_or(WAITING_DEFAULT_MINUTES);
                if !(1..=WAITING_MAX_MINUTES).contains(&minutes) {
                    return Err(format!("minutes must be 1..{WAITING_MAX_MINUTES} (limits.waiting.maxMinutes)"));
                }
                let now = now_ms();
                let until = now + minutes * 60_000;
                let w = SessionWaiting { reason, since: now, until_at: until, expires_at: until + WAITING_GRACE_MINUTES * 60_000, clear_on_output: false, output_grace_ms: 0 };
                e.rec.waiting = Some(w.clone());
                self.named_event("session.waiting_on", serde_json::json!({"sessionId": e.rec.id, "projectId": e.rec.project_id, "reason": w.reason, "untilAt": w.until_at}));
                self.push(&mut e);
                Ok(Some(w))
            }
            other => Err(format!("unknown waiting op '{}' (on, off, get)", other.chars().take(40).collect::<String>())),
        }
    }
}

/// `limits.waiting.*` defaults.
pub const WAITING_DEFAULT_MINUTES: i64 = 30;
pub const WAITING_GRACE_MINUTES: i64 = 5;
pub const WAITING_MAX_MINUTES: i64 = 10_080;
pub const WAITING_REASON_CHARS: usize = 200;

/// The one-line answer of the `waiting` frame / `infantry_waiting` tool.
pub fn waiting_line(w: Option<&SessionWaiting>, now: i64) -> String {
    match w {
        None => "not waiting".into(),
        Some(w) if now > w.expires_at => format!("waiting EXPIRED {} min past the expected end: {}", (now - w.until_at) / 60_000, w.reason),
        Some(w) => format!("waiting {} min of ~{}: {}", (now - w.since) / 60_000, (w.until_at - w.since) / 60_000, w.reason),
    }
}

impl Daemon {
    /// `session_restart` `{sessionId, force}`: the next turn is a first turn (fresh conversation); a running turn is
    /// refused unless `force`, which stops it first.
    pub fn restart(self: &Arc<Self>, sid: &str, force: bool) -> Result<(), String> {
        self.not_held("session_restart", sid)?;
        let entry = self.find(sid).ok_or_else(|| format!("unknown session '{sid}'"))?;
        let mut e = entry.lock().unwrap();
        if e.turn_active && !force {
            return Err(format!(
                "session '{sid}' is mid-turn (state={}); wait for the reply to finish, or confirm with force to stop it first",
                state_word(e.rec.state).to_ascii_uppercase()
            ));
        }
        let had_process = e.hs.is_some();
        if let Some(mut hs) = e.hs.take() {
            hs.close(true);
        }
        self.drop_tasks(&mut *e, "the session was restarted");
        e.turn_active = false;
        e.gen += 1;
        e.carry = None;
        Self::fresh(&mut e);
        Self::set_state(&mut e, SessionState::Idle);
        self.push(&mut e);
        self.emit(&mut e, wire::STATUS, wire::status("IDLE"));
        self.emit(&mut e, wire::STDERR, "[infantry] session restarted: the next turn starts a fresh conversation".into());
        if had_process {
            self.tunnel.revoke(&e.rec.id);
            self.notify(|o| o.on_exit(&e.rec));
        }
        Ok(())
    }

    /// The record of a session that never ran (restart, a swap across harness or role).
    fn fresh(e: &mut Entry) {
        let r = &mut e.rec;
        r.provider_session_id = None;
        r.run_count = 0;
        r.kill_outcome = None;
        r.killed_by = None;
        r.last_error = None;
        r.last_exit_code = None;
        r.child_pid = None;
        r.kept_process = None;
        r.is_process_alive = false;
        r.owner_id = None;
    }

    /// Sets the role check a role swap uses (the role catalog); unset = every role is accepted.
    pub fn set_role_check(&self, f: Arc<dyn Fn(&str) -> bool + Send + Sync>) {
        let _ = self.role_known.set(f);
    }

    /// `session_swap`: moves one session (no agent's) onto another provider / model / effort / role, in place.
    pub fn swap(self: &Arc<Self>, req: SessionSwap) -> Result<SessionSwapped, String> {
        self.swap_session(req, false)
    }

    /// `agent_swap`'s session consequence: the same in-place move for a session that belongs to an agent.
    pub fn swap_agent_session(self: &Arc<Self>, req: SessionSwap) -> Result<SessionSwapped, String> {
        self.swap_session(req, true)
    }

    fn swap_session(self: &Arc<Self>, req: SessionSwap, of_agent: bool) -> Result<SessionSwapped, String> {
        let sid = req.session_id.trim().to_string();
        let provider = req.provider.trim().to_lowercase();
        if provider.is_empty() {
            return Err("pick a provider to switch to".into());
        }
        let entry = self.find(&sid).ok_or("this session no longer exists")?;
        self.not_held("session_swap", &sid)?;
        let harness = self.harness_for(Some(&provider)).ok_or_else(|| format!("'{}' isn't available here; pick another provider", trunc(&provider, 40)))?;
        let mut e = entry.lock().unwrap();
        let clean = |v: &Option<String>| v.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(String::from);
        // SESSION-NAME-1: the display name is only how the session shows; it never touches role, routing or the process.
        let renamed = req.display_name.as_ref().map(|n| n.trim().chars().take(80).collect::<String>()).map(|n| Some(n).filter(|n| !n.is_empty()));
        if let Some(name) = renamed.clone() {
            let same_role = req.role.as_deref().map(|r| r.trim().to_lowercase()).is_none_or(|r| Some(r.as_str()).filter(|x| !x.is_empty()) == e.rec.role.as_deref().filter(|x| !x.is_empty()));
            let same_exec = harness.name() == e.rec.provider && clean(&req.model) == e.rec.model && clean(&req.effort) == e.rec.effort;
            if same_role && same_exec {
                e.rec.display_name = name;
                e.gen += 1;
                self.push(&mut e);
                return Ok(SessionSwapped {
                    session_id: e.rec.id.clone(),
                    provider: e.rec.provider.clone(),
                    model: e.rec.model.clone(),
                    default_model: None,
                    from: SwapExecutor { provider: Some(e.rec.provider.clone()), model: e.rec.model.clone(), effort: e.rec.effort.clone() },
                    new_conversation: false,
                    role: e.rec.role.clone(),
                    from_role: e.rec.role.clone(),
                });
            }
        }
        if !of_agent && e.rec.agent_id.as_deref().is_some_and(|a| !a.trim().is_empty()) {
            return Err("this session belongs to an agent; switch the agent instead (agent_swap)".into());
        }
        if e.turn_active {
            return Err("a reply is still running; wait for it to finish or stop it, then switch".into());
        }
        let role = req.role.as_deref().map(|r| r.trim().to_lowercase());
        let role_changes = role.as_ref().is_some_and(|r| Some(r.as_str()).filter(|x| !x.is_empty()) != e.rec.role.as_deref().filter(|x| !x.is_empty()));
        if role_changes {
            if e.rec.global {
                return Err("the Assistant's role is fixed; change its model, not its role".into());
            }
            if let Some(r) = role.as_deref().filter(|r| !r.is_empty()) {
                let ok = r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') && self.role_known.get().is_none_or(|k| k(r));
                if !ok {
                    return Err(format!("there is no role '{}'; pick another role", trunc(r, 40)));
                }
            }
        }
        // SWAP-ALLOW-1: the new model / role pass the same allow check as a start; a refusal changes nothing.
        let to_role = if role_changes { role.as_deref().filter(|r| !r.is_empty()) } else { e.rec.role.as_deref() };
        self.validate_executor(clean(&req.model).as_deref(), to_role, "switch")?;
        if let Some(name) = renamed {
            e.rec.display_name = name;
        }
        let from = SwapExecutor { provider: Some(e.rec.provider.clone()), model: e.rec.model.clone(), effort: e.rec.effort.clone() };
        let from_role = e.rec.role.clone();
        let crosses = harness.name() != e.rec.provider;
        // The process runs with the old model / CLI / persona: it goes; a same-harness model change resumes the conversation.
        if let Some(mut hs) = e.hs.take() {
            hs.close(false);
            e.rec.is_process_alive = false;
            e.rec.child_pid = None;
        }
        self.drop_tasks(&mut *e, "its CLI was replaced (switch)");
        e.rec.model = clean(&req.model);
        e.rec.effort = clean(&req.effort);
        if crosses || role_changes {
            let carry = self.carry_text(&e, &from);
            e.rec.provider = harness.name().to_string();
            if role_changes {
                e.rec.role = role.filter(|r| !r.is_empty());
            }
            Self::fresh(&mut e);
            e.carry = carry;
        }
        Self::set_state(&mut e, SessionState::Idle);
        e.gen += 1;
        self.push(&mut e);
        let line = format!(
            "[infantry] switched to {} {}{}",
            e.rec.provider,
            e.rec.model.as_deref().unwrap_or("default"),
            if crosses || role_changes { "; the conversation so far goes with the next turn" } else { "" }
        );
        self.emit(&mut e, wire::STDERR, line);
        Ok(SessionSwapped {
            session_id: e.rec.id.clone(),
            provider: e.rec.provider.clone(),
            model: e.rec.model.clone(),
            default_model: None,
            from,
            new_conversation: false,
            role: e.rec.role.clone(),
            from_role,
        })
    }

    /// HARNESS-CARRY-1: the conversation so far as text for the next first turn (None when there is none).
    fn carry_text(&self, e: &Entry, from: &SwapExecutor) -> Option<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut reply = String::new();
        let flush = |reply: &mut String, lines: &mut Vec<String>| {
            if !reply.trim().is_empty() {
                lines.push(format!("Assistant: {}", reply.trim()));
            }
            reply.clear();
        };
        for (_, frame) in &e.history {
            let Ok(env) = serde_json::from_str::<Envelope>(frame) else { continue };
            match env.r#type.as_str() {
                wire::TURN => {
                    flush(&mut reply, &mut lines);
                    lines.push(format!("User: {}", env.data.trim()));
                }
                wire::TEXT_DELTA => reply.push_str(&env.data),
                _ => {}
            }
        }
        flush(&mut reply, &mut lines);
        // A carry not yet delivered (two swaps in a row) still holds the older part.
        let older = e.carry.clone().unwrap_or_default();
        if lines.is_empty() && older.is_empty() {
            return None;
        }
        let mut body = lines.join("\n\n");
        if body.chars().count() > CARRY_MAX_CHARS {
            let skip = body.chars().count() - CARRY_MAX_CHARS;
            body = format!("[... older part left out]\n{}", body.chars().skip(skip).collect::<String>());
        }
        let head = format!(
            "[infantry] This conversation moved here from {} {}. The conversation so far:",
            from.provider.as_deref().unwrap_or("another harness"),
            from.model.as_deref().unwrap_or("default")
        );
        Some(if older.is_empty() { format!("{head}\n\n{body}\n\n[end of the earlier conversation]") } else { format!("{older}\n\n{body}") })
    }

    /// `session_stats_get` `{sessionId}`: the `session_stats` body.
    /// When the CLI keeps its own local record of the session (Claude's transcript, pi's jsonl, opencode's db), every
    /// harness field comes from that record, exactly as the Kotlin app read it (STATS-1): one point per model request,
    /// the reported cost, the context window from a local catalog. Otherwise (no record yet, a harness without one) the
    /// counts the daemon captured from the live stream are served.
    pub fn stats_json(&self, sid: &str) -> Result<String, String> {
        let entry = self.find(sid).ok_or_else(|| format!("unknown session '{sid}'"))?;
        let (provider, psid, live_model, runner) = {
            let e = entry.lock().unwrap();
            (e.rec.provider.clone(), e.rec.provider_session_id.clone(), e.stats.models.last().cloned(), e.rec.runner.clone())
        };
        let harness = self.harness_for(Some(&provider));
        // RR-7: a session on a remote runner has its CLI's record on that runner's host: read it there.
        let probe = self.runner_probe(&runner);
        // Read outside the session lock: a real transcript runs to tens of MB.
        let store = psid
            .as_deref()
            .filter(|p| !p.is_empty())
            .and_then(|p| match &probe {
                Some(pr) => harness.as_ref()?.store_stats_via(pr, p),
                None => harness.as_ref()?.store_stats(p),
            })
            .map(|ev| infantry_harness::stats::fold(&ev));
        let limit_model = store.as_ref().and_then(|s| s.last_model.clone().or_else(|| s.models.last().cloned())).or(live_model);
        let limit = limit_model.as_deref().and_then(|m| {
            probe.as_ref().and_then(|pr| harness.as_ref()?.context_window_via(pr, m)).filter(|n| *n > 0).or_else(|| self.context_window_of(harness.as_ref(), m))
        });
        if let Some(st) = store {
            let r = entry.lock().unwrap().rec.clone();
            let mut v = st.to_json(limit);
            let o = v.as_object_mut().expect("an object");
            o.insert("sessionId".into(), json!(r.id));
            o.insert("harness".into(), json!(r.provider));
            o.insert("providerSessionId".into(), json!(r.provider_session_id));
            o.insert("status".into(), json!(state_word(r.state)));
            o.insert("source".into(), json!("store"));
            return Ok(v.to_string());
        }
        let e = entry.lock().unwrap();
        let s = &e.stats;
        let r = &e.rec;
        let tok = |v: Option<u64>| if s.usage_seen { v } else { None };
        let mut top: Vec<_> = s.tools.iter().map(|(k, v)| (k, *v, if s.usage_seen { s.tokens_added.get(k).copied() } else { None })).collect();
        // Most tokens added first (unmeasured last), then most calls, then name: the Kotlin order.
        top.sort_by(|a, b| b.2.map_or(-1, |x| x as i64).cmp(&a.2.map_or(-1, |x| x as i64)).then(b.1.cmp(&a.1)).then(a.0.cmp(b.0)));
        let top: Vec<_> = top.into_iter().map(|(k, n, t)| json!({"tool": k, "calls": n, "tokensAdded": t})).collect();
        let v = json!({
            "sessionId": r.id, "harness": r.provider, "providerSessionId": r.provider_session_id,
            "status": state_word(r.state), "startedAt": s.first_at, "endedAt": s.last_at,
            "durationMs": s.first_at.zip(s.last_at).map(|(a, b)| b - a),
            "userPrompts": s.user_prompts, "assistantTurns": s.assistant_turns, "toolUses": s.tool_uses,
            "models": if s.models.is_empty() { None } else { Some(&s.models) },
            "lastContextTokens": tok(s.last_context_tokens), "modelContextLimit": limit,
            "billedTokens": tok(Some(s.billed_tokens)),
            "series": if s.usage_seen { Some(s.series.iter().map(|(at, c, b)| json!({"at": at, "contextTokens": c, "cumulativeBilledTokens": b})).collect::<Vec<_>>()) } else { None },
            "topSources": if top.is_empty() { None } else { Some(top) },
            "costTotal": null, "unattributedToolTokens": if s.usage_seen { Some(s.unattributed_tool_tokens) } else { None }, "firstContextTokens": tok(s.first_context_tokens),
            "source": "live",
        });
        Ok(v.to_string())
    }

    /// The probe of the runner a remote session ran on; None for `local` (the daemon's own files) or when it cannot be built.
    fn runner_probe(&self, runner: &str) -> Option<crate::compose::remote_ws::RunnerProbe> {
        if !infantry_runner_source::remote::is_remote(Some(runner)) {
            return None;
        }
        let entry = self.runner_registry().resolve(runner).ok()?;
        let handle = tokio::runtime::Handle::try_current().ok()?;
        Some(crate::compose::remote_ws::RunnerProbe::new(entry.runner, handle))
    }

    /// The context window of `model` from a LOCAL catalog: the session's own harness first, then any other harness's
    /// catalog that lists the id (Kotlin `anyCatalogLimit`: Claude states none of its own). Never guessed from a name.
    fn context_window_of(&self, own: Option<&Arc<dyn crate::harness::Harness>>, model: &str) -> Option<u64> {
        if let Some(n) = own.and_then(|h| h.context_window(model)) {
            return Some(n).filter(|n| *n > 0);
        }
        let mut all = vec![self.harness.clone()];
        all.extend(self.harnesses.lock().unwrap().iter().cloned());
        all.iter().filter(|h| own.is_none_or(|o| o.name() != h.name())).find_map(|h| h.context_window(model)).filter(|n| *n > 0)
    }

    /// Starts the watchdog loop (once).
    pub fn start_watchdog(self: &Arc<Self>, ports: Arc<dyn WatchPorts>, cfg: WatchConfig) {
        let d = self.clone();
        crate::sessions::spawn_bg(async move {
            let mut t = tokio::time::interval(Duration::from_millis(cfg.poll_ms.max(1)));
            t.tick().await;
            loop {
                t.tick().await;
                let (d, p) = (d.clone(), ports.clone());
                let _ = tokio::task::spawn_blocking(move || d.watch_tick(&*p, &cfg, now_ms())).await;
            }
        });
    }

    /// INFANTRY BUG 3d496b35: the background count shows only tasks that really run. A session whose CLI process is gone
    /// (no handle, the handle reports it dead, or its local pid no longer runs) loses every task; a task with no end seen
    /// past `background_max_ms` is dropped as probably ended. Same code on Windows and Linux (`job::alive`).
    fn sweep_tasks(self: &Arc<Self>, e: &mut Entry, cfg: &WatchConfig, now: i64) {
        if e.rec.background_tasks.is_empty() {
            return;
        }
        let handle_alive = e.hs.as_ref().is_some_and(|h| h.process_alive());
        let pid_dead = e.rec.runner == infantry_runner_source::LOCAL
            && e.rec.child_pid.and_then(|p| u32::try_from(p).ok()).is_some_and(|p| !infantry_runner::job::alive(p));
        if !handle_alive || pid_dead {
            self.drop_tasks(e, "its CLI process is gone");
            return;
        }
        if cfg.background_max_ms > 0 {
            let old: Vec<String> = e.rec.background_tasks.iter().filter(|t| now - t.started_at >= cfg.background_max_ms).map(|t| t.id.clone()).collect();
            if !old.is_empty() {
                let why = format!("no end seen in {} min, probably ended", cfg.background_max_ms / 60_000);
                self.drop_some_tasks(e, &old, &why);
            }
        }
    }

    /// One watchdog pass: `session.watch` on every record whose watch changed, then the nudges and attention items.
    pub fn watch_tick(self: &Arc<Self>, ports: &dyn WatchPorts, cfg: &WatchConfig, now: i64) {
        let (quiet, hung) = ports.limits();
        let cfg = &WatchConfig { quiet_ms: quiet.unwrap_or(cfg.quiet_ms), hung_kill_ms: hung.unwrap_or(cfg.hung_kill_ms), blocked_ms: ports.blocked_limit().unwrap_or(cfg.blocked_ms), idle_work_ms: ports.idle_work_limit().unwrap_or(cfg.idle_work_ms), background_max_ms: ports.background_max_limit().unwrap_or(cfg.background_max_ms), ..cfg.clone() };
        let entries: Vec<_> = self.list.lock().unwrap().iter().map(|(_, e)| e.clone()).collect();
        let mut acts = Vec::new();
        for entry in entries {
            let mut e = entry.lock().unwrap();
            if e.removed {
                continue;
            }
            self.sweep_tasks(&mut e, cfg, now);
            let (mut watch, key) = if ports.enabled(e.rec.project_id.as_deref()) {
                let pending = if e.rec.state == SessionState::Idle || e.turn_active { ports.pending(&e.rec, now) } else { None };
                evaluate(&e.rec, e.turn_active, e.turn_started, pending.as_ref(), now, cfg)
            } else {
                (AgentWatch { state: "IDLE".into(), pending_since: None, pending: None, last_activity_at: e.rec.last_heartbeat, nudges: 0 }, None)
            };
            let mut key = if ports.enabled(e.rec.project_id.as_deref()) && e.turn_active {
                let b = ports.blocked(&e.rec, now);
                apply_blocked(&mut watch, true, b.as_ref(), now, cfg).or(key)
            } else {
                key
            };
            // SESSION-GHOST-1 B: at rest, its work still open, nothing pending for it, silent past the limit: one notice per run.
            let mut idle_work = None;
            if key.is_none() && ports.enabled(e.rec.project_id.as_deref()) {
                idle_work = idle_work_minutes(&e.rec, e.turn_active, e.turn_started, now, cfg)
                    .filter(|_| ports.work_open(&e.rec) && ports.pending(&e.rec, now).is_none() && ports.blocked(&e.rec, now).is_none());
                if idle_work.is_some() {
                    key = Some(format!("idle:{}:{}", e.rec.id, e.rec.run_count));
                }
            }
            // A BUSY turn silent past the kill limit: its child is hung, the next turn replaces it.
            let silent = now - watch.last_activity_at;
            if e.turn_active && cfg.hung_kill_ms > 0 && silent >= cfg.hung_kill_ms {
                e.hung = true;
            }
            match &key {
                None => e.episode = None,
                Some(k) if e.episode.as_ref().is_none_or(|ep| &ep.key != k) => e.episode = Some(Episode { key: k.clone(), ..Default::default() }),
                _ => {}
            }
            let mut episode = e.episode.take();
            if let Some(ep) = episode.as_mut() {
                if let Some(mins) = idle_work.filter(|_| !ep.raised) {
                    ep.raised = true;
                    let last = e.rec.last_action.clone().unwrap_or_else(|| "-".into());
                    acts.push(Act::Raise(
                        e.rec.clone(),
                        "watchdog_idle".into(),
                        format!("Agent {} has had no turn and no output for {mins} min while its work is still open; last action: {last} (the session is left as it is).", label(&e.rec)),
                    ));
                }
                match watch.state.as_str() {
                    "QUIET" if !ep.raised => {
                        ep.raised = true;
                        let mins = (now - watch.last_activity_at) / 60_000;
                        acts.push(Act::Raise(
                            e.rec.clone(),
                            "watchdog_quiet".into(),
                            format!("Agent {} has printed nothing for {mins} min while its turn runs; it may be stuck (the session is left running).", label(&e.rec)),
                        ));
                    }
                    "BLOCKED" if !ep.raised => {
                        ep.raised = true;
                        let mins = (now - watch.pending_since.unwrap_or(now)) / 60_000;
                        acts.push(Act::Raise(
                            e.rec.clone(),
                            "watchdog_blocked".into(),
                            format!("Agent {} is BLOCKED for {mins} min: {} (nobody answered; the session is left waiting).", label(&e.rec), watch.pending.clone().unwrap_or_default()),
                        ));
                    }
                    "STALLED" => {
                        if ep.nudges < 1 {
                            ep.nudges += 1;
                            ep.nudged_at = now;
                            let body = format!("You have a pending item: {}. Reply with status or finish it.", watch.pending.clone().unwrap_or_default());
                            acts.push(Act::Nudge(e.rec.clone(), body));
                        } else if !ep.raised && now - ep.nudged_at >= cfg.nudge_interval_ms {
                            ep.raised = true;
                            acts.push(Act::Raise(
                                e.rec.clone(),
                                "watchdog_stalled".into(),
                                format!("Agent {} is STALLED: {}; {} nudge(s) did not resolve it.", label(&e.rec), watch.pending.clone().unwrap_or_default(), ep.nudges),
                            ));
                        }
                    }
                    _ => {}
                }
                watch.nudges = ep.nudges;
            }
            e.episode = episode;
            // The card's status line: a BUSY turn silent past `session.stalledMinutes` reads as stalled.
            let label = match watch.state.as_str() {
                "QUIET" => Some(format!("stalled: BUSY, no output for {} min", (now - watch.last_activity_at) / 60_000)),
                "BLOCKED" => Some(format!("blocked: {}", watch.pending.clone().unwrap_or_default())),
                _ => None,
            };
            let changed = e.rec.watch.as_ref().is_none_or(|w| w.state != watch.state || w.pending != watch.pending || w.nudges != watch.nudges) || e.rec.watch_label != label;
            if changed {
                e.rec.watch_label = label;
                e.rec.watch = Some(watch);
                self.push(&mut e);
            }
        }
        for a in acts {
            match a {
                Act::Raise(rec, outcome, detail) => ports.raise(&rec, &outcome, &detail),
                Act::Nudge(rec, body) => {
                    ports.nudge(&rec, &body);
                }
            }
        }
    }

    /// BASICS-KILL-1: ticket `ticket_id` is done: its worker sessions are killed and removed once at rest. A session that
    /// flagged itself waiting, a dormant (parked) one and one live in another app are never removed. Returns the ids
    /// removed now (a busy one is removed when its turn ends).
    pub fn reap_done(self: &Arc<Self>, ticket_id: &str, also: Option<&str>) -> Vec<String> {
        let ids: Vec<String> = self
            .records()
            .into_iter()
            .filter(|r| r.ticket_id.as_deref() == Some(ticket_id) || also.is_some_and(|s| s == r.id))
            .map(|r| r.id)
            .collect();
        let mut out = Vec::new();
        for id in ids {
            if self.reap_one(&id) {
                out.push(id);
            }
        }
        out
    }

    /// Reaps one worker now, or marks it for its turn's end. False = not removed now.
    pub(super) fn reap_one(self: &Arc<Self>, id: &str) -> bool {
        if self.held.lock().unwrap().contains_key(id) {
            return false;
        }
        let Some(entry) = self.find(id) else { return false };
        {
            let mut e = entry.lock().unwrap();
            if e.rec.waiting.is_some() || e.rec.dormant || !e.rec.queued.is_empty() {
                e.reap_pending = false;
                infantry_core::ilog!(info, "[infantry] done-worker reaper kept session {id}: it is waiting, parked or has queued messages");
                return false;
            }
            if e.turn_active {
                e.reap_pending = true;
                return false;
            }
        }
        let _ = self.stop_session(id, "done-worker reaper");
        if self.delete(id).is_ok() {
            infantry_core::ilog!(info, "[infantry] removed worker session {id}: its ticket is done (autoRemoveDoneWorkers)");
            true
        } else {
            false
        }
    }
}

fn trunc(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use infantry_protocol::frames as f;

    fn rec(state: &str) -> SessionRecord {
        serde_json::from_value(json!({"id": "s1", "provider": "stub", "workingDir": ".", "spawnedAt": 0, "lastHeartbeat": 0, "state": state})).unwrap()
    }

    #[test]
    fn a_turn_blocked_on_an_unanswered_prompt_reads_blocked_after_the_limit() {
        let cfg = WatchConfig::default();
        let r = rec("BUSY");
        let card = Pending { key: "p1".into(), since: 10_000, summary: "approve Bash: rm x".into() };
        let at = |now: i64, active: bool, p: Option<&Pending>| {
            let (mut w, key) = evaluate(&r, active, 10_000, None, now, &cfg);
            let k = apply_blocked(&mut w, active, p, now, &cfg).or(key);
            (w, k)
        };
        let (w, _) = at(10_000 + cfg.blocked_ms - 1, true, Some(&card));
        assert_eq!(w.state, "WORKING", "under the limit it is still working");
        let (w, key) = at(10_000 + cfg.blocked_ms, true, Some(&card));
        assert_eq!((w.state.as_str(), key.as_deref()), ("BLOCKED", Some("blocked:p1")));
        assert_eq!(w.pending.as_deref(), Some("approve Bash: rm x"));
        assert_eq!(at(10_000 + cfg.blocked_ms, true, None).0.state, "WORKING", "an answered card clears it");
        assert_eq!(at(10_000 + cfg.blocked_ms, false, Some(&card)).0.state, "IDLE", "only a running turn blocks");
        let off = WatchConfig { blocked_ms: 0, ..cfg };
        let mut w = evaluate(&r, true, 10_000, None, 99_999_999, &off).0;
        assert!(apply_blocked(&mut w, true, Some(&card), 99_999_999, &off).is_none(), "0 = never");
    }

    #[test]
    fn a_silent_turn_is_quiet_never_failed() {
        let cfg = WatchConfig::default();
        let r = rec("BUSY");
        let (w, key) = evaluate(&r, true, 1_000, None, 1_000 + cfg.quiet_ms, &cfg);
        assert_eq!(w.state, "QUIET");
        assert!(key.is_some());
        let (w, _) = evaluate(&r, true, 1_000, None, 1_000 + 60_000, &cfg);
        assert_eq!(w.state, "WORKING", "an interactive CLI working for a minute is not stuck (bug 800ec30c)");
    }

    #[test]
    fn at_rest_with_a_pending_item_stalls_and_waiting_flag_never_escalates() {
        let cfg = WatchConfig::default();
        let mut r = rec("IDLE");
        let p = Pending { key: "m1".into(), since: 0, summary: "mail from pm".into() };
        assert_eq!(evaluate(&r, false, 0, Some(&p), 60_000, &cfg).0.state, "WAITING");
        let (w, key) = evaluate(&r, false, 0, Some(&p), cfg.stall_ms, &cfg);
        assert_eq!((w.state.as_str(), key.as_deref()), ("STALLED", Some("m1")));
        r.waiting = serde_json::from_value(json!({"reason": "owner", "since": 0})).ok();
        if r.waiting.is_some() {
            let (w, key) = evaluate(&r, false, 0, Some(&p), cfg.stall_ms * 10, &cfg);
            assert_eq!((w.state.as_str(), key), ("WAITING", None));
        }
        assert_eq!(evaluate(&rec("IDLE"), false, 0, None, 1 << 40, &cfg).0.state, "IDLE");
    }

    #[test]
    fn stats_count_only_what_was_reported() {
        let mut s = Stats::default();
        s.turn(Some("m"));
        s.tool("Bash");
        assert!(!s.usage_seen);
        s.usage(crate::harness::TokenUsage { input: 10, cached: 5, output: 3, reasoning: 0 });
        assert_eq!((s.last_context_tokens, s.billed_tokens, s.tool_uses), (Some(15), 18, 1));
    }

    #[test]
    fn tool_growth_is_credited_to_a_lone_tool_and_shared_steps_stay_unattributed() {
        let u = |ctx| crate::harness::TokenUsage { input: ctx, cached: 0, output: 1, reasoning: 0 };
        let mut s = Stats::default();
        s.usage(u(100));
        s.tool("Read");
        s.usage(u(150)); // Read alone: +50
        s.tool("Bash");
        s.tool("Grep");
        s.usage(u(190)); // two tools: +40 unattributed
        s.tool("Read");
        s.usage(u(120)); // a shrink credits nothing
        assert_eq!(s.tokens_added.get("Read"), Some(&50));
        assert_eq!(s.unattributed_tool_tokens, 40);
        assert!(s.tokens_added.get("Bash").is_none());
    }

    #[test]
    fn frames_have_kotlin_names() {
        assert_eq!((f::SESSION_RESTART, f::SESSION_SWAP, f::SESSION_SWAPPED, f::SESSION_STATS_GET, f::SESSION_STATS), (
            "session_restart", "session_swap", "session_swapped", "session_stats_get", "session_stats"
        ));
    }
}

#[cfg(test)]
mod idle_work_tests {
    //! SESSION-GHOST-1 B: a worker at rest on open work raises ONE notice after the limit; a new turn re-arms it; a
    //! worker waiting on an answer, a closed ticket or a limit of 0 raises nothing. The clock is the `now` passed in.
    use super::*;
    use crate::sessions::{Config, NewOpts};
    use std::sync::atomic::{AtomicBool, Ordering as O};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        open: AtomicBool,
        question: AtomicBool,
        raised: Mutex<Vec<(String, String)>>,
    }
    impl WatchPorts for Fake {
        fn work_open(&self, _r: &SessionRecord) -> bool {
            self.open.load(O::SeqCst)
        }
        fn blocked(&self, _r: &SessionRecord, _now: i64) -> Option<Pending> {
            self.question.load(O::SeqCst).then(|| Pending { key: "q".into(), since: 0, summary: "a question".into() })
        }
        fn raise(&self, _r: &SessionRecord, outcome: &str, detail: &str) {
            self.raised.lock().unwrap().push((outcome.into(), detail.into()));
        }
    }

    const MIN: i64 = 60_000;

    /// A worker on ticket t1 at rest since `t0` (its last turn and output), its last action "Bash npm run dev".
    fn setup(t0: i64) -> (Arc<Daemon>, String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("infantry-idle-work-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = Daemon::new(Arc::new(crate::harness::stub::Stub::default()), Config::new(dir.clone(), dir.clone())).unwrap();
        let sid = d.launch(NewOpts { ticket_id: Some("t1".into()), ..Default::default() }).unwrap();
        rest(&d, &sid, t0);
        (d, sid, dir)
    }

    fn rest(d: &Daemon, sid: &str, at: i64) {
        let en = d.find(sid).unwrap();
        let mut e = en.lock().unwrap();
        e.turn_active = false;
        e.turn_started = at;
        e.rec.state = SessionState::Idle;
        e.rec.spawned_at = at;
        e.rec.last_turn_at = Some(at);
        e.rec.last_output_at = Some(at);
        e.rec.last_action = Some("Bash npm run dev".into());
    }

    fn tick(d: &Arc<Daemon>, p: &Fake, now: i64) -> usize {
        d.watch_tick(p, &WatchConfig::default(), now);
        p.raised.lock().unwrap().len()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_idle_worker_on_open_work_raises_one_notice_and_a_new_turn_re_arms_it() {
        let t0 = 1_000_000;
        let (d, sid, dir) = setup(t0);
        let p = Fake::default();
        p.open.store(true, O::SeqCst);
        assert_eq!(tick(&d, &p, t0 + 19 * MIN), 0, "under the limit: nothing");
        assert_eq!(tick(&d, &p, t0 + 20 * MIN), 1, "at the limit: one notice");
        let (outcome, detail) = p.raised.lock().unwrap()[0].clone();
        assert_eq!(outcome, "watchdog_idle");
        assert!(detail.contains("20 min") && detail.contains("Bash npm run dev"), "{detail}");
        assert_eq!(tick(&d, &p, t0 + 90 * MIN), 1, "ONE notice, not one per tick");
        // A new turn (and its end) re-arms it.
        d.find(&sid).unwrap().lock().unwrap().rec.run_count += 1;
        let t1 = t0 + 100 * MIN;
        rest(&d, &sid, t1);
        assert_eq!(tick(&d, &p, t1 + 5 * MIN), 1);
        assert_eq!(tick(&d, &p, t1 + 25 * MIN), 2, "the next silence raises again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_notice_when_waiting_on_an_answer_or_the_work_is_closed_or_the_limit_is_off() {
        let t0 = 1_000_000;
        let (d, sid, dir) = setup(t0);
        let p = Fake::default();
        assert_eq!(tick(&d, &p, t0 + 60 * MIN), 0, "the ticket is not in progress");
        p.open.store(true, O::SeqCst);
        p.question.store(true, O::SeqCst);
        assert_eq!(tick(&d, &p, t0 + 60 * MIN), 0, "a pending question is already shown");
        p.question.store(false, O::SeqCst);
        d.find(&sid).unwrap().lock().unwrap().rec.waiting = Some(SessionWaiting { reason: "owner".into(), since: 0, until_at: i64::MAX, expires_at: i64::MAX, clear_on_output: false, output_grace_ms: 0 });
        assert_eq!(tick(&d, &p, t0 + 60 * MIN), 0, "it said it waits");
        d.find(&sid).unwrap().lock().unwrap().rec.waiting = None;
        d.watch_tick(&p, &WatchConfig { idle_work_ms: 0, ..WatchConfig::default() }, t0 + 60 * MIN);
        assert_eq!(p.raised.lock().unwrap().len(), 0, "0 = off");
        assert_eq!(tick(&d, &p, t0 + 60 * MIN), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod background_sweep_tests {
    //! INFANTRY BUG 3d496b35 ("19 background"): the watchdog keeps the background count to tasks that really run. A
    //! session whose CLI is gone (no handle, a dead handle, a dead local pid) loses them all; a task with no end seen past
    //! `session.backgroundMaxMinutes` is dropped as probably ended; a live CLI under the bound keeps its tasks.
    use super::*;
    use crate::harness::{HarnessSession, RunStart, Turn};
    use crate::sessions::{Config, NewOpts};
    use infantry_protocol::session::BackgroundTaskView;

    struct Fake;
    impl WatchPorts for Fake {
        fn raise(&self, _r: &SessionRecord, _o: &str, _d: &str) {}
    }

    /// A CLI process that is up (the stub's never is).
    struct Alive;
    impl HarnessSession for Alive {
        fn send_turn(&mut self, _t: Turn) -> Result<RunStart, String> {
            Err("not used".into())
        }
        fn interrupt(&mut self) -> bool {
            false
        }
        fn close(&mut self, _force: bool) {}
        fn process_alive(&self) -> bool {
            true
        }
    }

    const MIN: i64 = 60_000;

    fn setup(alive: bool, started: &[i64]) -> (Arc<Daemon>, String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("infantry-bg-sweep-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = Daemon::new(Arc::new(crate::harness::stub::Stub::default()), Config::new(dir.clone(), dir.clone())).unwrap();
        let sid = d.launch(NewOpts::default()).unwrap();
        {
            let en = d.find(&sid).unwrap();
            let mut e = en.lock().unwrap();
            e.turn_active = false;
            if alive {
                e.hs = Some(Box::new(Alive));
            }
            e.rec.background_tasks = started.iter().enumerate().map(|(i, at)| BackgroundTaskView { id: format!("b{i}"), label: format!("task {i}"), started_at: *at }).collect();
        }
        (d, sid, dir)
    }

    fn ids(d: &Daemon, sid: &str) -> Vec<String> {
        d.find(sid).unwrap().lock().unwrap().rec.background_tasks.iter().map(|t| t.id.clone()).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_whose_cli_is_gone_loses_every_task() {
        let (d, sid, dir) = setup(false, &[1_000, 2_000]);
        d.watch_tick(&Fake, &WatchConfig::default(), 3_000);
        assert!(ids(&d, &sid).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_dead_local_pid_drops_the_tasks_even_with_a_handle() {
        let (d, sid, dir) = setup(true, &[1_000]);
        // A pid that ran and exited: a finished child of this test.
        let mut child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "true" }).args(if cfg!(windows) { &["/C", "exit"][..] } else { &[][..] }).spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        drop(child);
        d.find(&sid).unwrap().lock().unwrap().rec.child_pid = Some(pid as i64);
        d.watch_tick(&Fake, &WatchConfig::default(), 2_000);
        assert!(ids(&d, &sid).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_task_with_no_end_seen_past_the_bound_expires_and_a_younger_one_stays() {
        let t0 = 10_000_000;
        let (d, sid, dir) = setup(true, &[t0, t0 + 100 * MIN]);
        d.watch_tick(&Fake, &WatchConfig::default(), t0 + 239 * MIN);
        assert_eq!(ids(&d, &sid).len(), 2, "under the bound both run");
        d.watch_tick(&Fake, &WatchConfig::default(), t0 + 240 * MIN);
        assert_eq!(ids(&d, &sid), vec!["b1".to_string()]);
        d.watch_tick(&Fake, &WatchConfig { background_max_ms: 0, ..WatchConfig::default() }, t0 + 999 * MIN);
        assert_eq!(ids(&d, &sid).len(), 1, "0 = off");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
