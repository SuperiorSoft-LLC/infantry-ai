// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! The mail router: addressing (session id, agent id, `role`, `role@project`, `starter`), the cross-project guard,
//! the pre-delivery hook, wake policy (mode, debounce, hard bound) and delivery into session turns.
//!
//! Sessions are reached through two seams the daemon implements: [`SessionDirectory`] (who exists, who is busy,
//! which project) and [`TurnSink`] (inject a turn). Timers are explicit: the daemon calls [`MailRouter::tick`] on
//! its scheduler and [`MailRouter::session_idle`] when a turn ends; nothing here spawns a thread.
//!
//! INFANTRY-MAIL-1: a send is answered once the mail is stored. The hook and the delivery run afterwards on the runner the
//! daemon hands to [`MailRouter::run_in_background`], one receiver's mails one after the other, receivers side by side.
//! Without a runner (tests) they run inside the call.
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, RwLock, Weak};

use infantry_protocol::MessageOrigin;
use regex::Regex;

use super::mailbox::{DeliveryOutcome, FanOutResult, MailDelivery, MailResult, Mailbox};
use super::message::{is_automation, MailFanOutRequest, MailSendRequest, Message, WaitingOn, STARTER, SYSTEM};
use super::render::{self, DeliveryMode};

/// One session as the router sees it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionInfo {
    pub id: String,
    pub project_id: Option<String>,
    pub role: Option<String>,
    pub agent_id: Option<String>,
    /// A turn is in flight.
    pub busy: bool,
    /// Its process is up.
    pub live: bool,
    /// It can be resumed to take a turn.
    pub resumable: bool,
    pub last_active: i64,
}

/// A project as addressing knows it: `role@<key>` matches the id or the key (case-insensitive).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectRef {
    pub id: String,
    pub key: String,
}

pub trait SessionDirectory: Send + Sync {
    fn sessions(&self) -> Vec<SessionInfo>;
    fn projects(&self) -> Vec<ProjectRef>;
    /// The session that started `session`'s ticket, when one did.
    fn starter_of(&self, session: &str) -> Option<String>;
    fn session(&self, id: &str) -> Option<SessionInfo> {
        self.sessions().into_iter().find(|s| s.id == id)
    }
}

pub trait TurnSink: Send + Sync {
    /// Starts (or resumes into) a turn of `session` with `text`. Err = could not.
    fn inject(&self, session: &str, text: &str, origin: &MessageOrigin) -> Result<(), String>;
}

/// The pre-delivery hook's answer for one message.
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingVerdict {
    /// Deliver as is.
    Pass,
    /// Handled by the hook: mark read, wake nobody.
    Handled,
    /// Deliver this text instead of the rendered message.
    Replace(String),
}

type IncomingHook = Arc<dyn Fn(&Message) -> IncomingVerdict + Send + Sync>;
type SentListener = Arc<dyn Fn(&Message) + Send + Sync>;
/// One piece of delivery work.
pub type Job = Box<dyn FnOnce() + Send>;

struct Background {
    router: Weak<MailRouter>,
    run: Box<dyn Fn(Job) + Send + Sync>,
}

/// Takes `recipient` out of the running pumps when the pump ends, a panic included: a name left in there would never get
/// mail again.
struct Pumping<'a>(&'a Mutex<HashSet<String>>, &'a str);

impl Drop for Pumping<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(self.1);
    }
}

/// Lets a held message go when the hook is done with it, a panic included.
struct Held<'a>(&'a Mailbox, &'a str);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.release(self.1);
    }
}

/// Wake policy (`mail.wakeMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WakeMode {
    Never,
    /// Automation mail does not wake, except a bg job's final notice.
    #[default]
    Real,
    All,
}

impl WakeMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "never" => WakeMode::Never,
            "all" => WakeMode::All,
            _ => WakeMode::Real,
        }
    }
}

/// Router settings, read on every use.
#[derive(Debug, Clone, PartialEq)]
pub struct RouterConfig {
    pub wake_mode: WakeMode,
    pub wake_max_ms: i64,
    pub wake_debounce_ms: i64,
    pub coalesce_max: usize,
    pub delivery_mode: DeliveryMode,
    pub automation_footer: Option<String>,
}

impl Default for RouterConfig {
    fn default() -> Self {
        RouterConfig { wake_mode: WakeMode::Real, wake_max_ms: 120_000, wake_debounce_ms: 20_000, coalesce_max: 10, delivery_mode: DeliveryMode::Full, automation_footer: None }
    }
}

pub struct MailRouter {
    mailbox: Arc<Mailbox>,
    dir: Arc<dyn SessionDirectory>,
    turns: Arc<dyn TurnSink>,
    config: Arc<dyn Fn() -> RouterConfig + Send + Sync>,
    incoming: RwLock<Option<IncomingHook>>,
    sent: RwLock<Vec<SentListener>>,
    pumping: Mutex<HashSet<String>>,
    background: RwLock<Option<Background>>,
    /// Stored mail on its way through the hook, per receiver; a receiver is in here while a job works on its mails.
    arriving: Mutex<HashMap<String, VecDeque<Message>>>,
    bg_final: Regex,
}

impl MailRouter {
    pub fn new(mailbox: Arc<Mailbox>, dir: Arc<dyn SessionDirectory>, turns: Arc<dyn TurnSink>, config: Arc<dyn Fn() -> RouterConfig + Send + Sync>) -> Self {
        MailRouter {
            mailbox,
            dir,
            turns,
            config,
            incoming: RwLock::new(None),
            sent: RwLock::new(Vec::new()),
            pumping: Mutex::new(HashSet::new()),
            background: RwLock::new(None),
            arriving: Mutex::new(HashMap::new()),
            bg_final: Regex::new(r"bg job \S+ (finished|ended without an exit code|still running after)").unwrap(),
        }
    }

    pub fn mailbox(&self) -> &Arc<Mailbox> {
        &self.mailbox
    }

    /// Runs the hook and the delivery with `run` (each job on a thread that may block) instead of inside the call.
    pub fn run_in_background(self: &Arc<Self>, run: impl Fn(Job) + Send + Sync + 'static) {
        *self.background.write().unwrap() = Some(Background { router: Arc::downgrade(self), run: Box::new(run) });
    }

    /// `work` on the runner; false when there is none.
    fn later(&self, work: impl FnOnce(&MailRouter) + Send + 'static) -> bool {
        let g = self.background.read().unwrap();
        let Some(b) = g.as_ref() else { return false };
        let router = b.router.clone();
        (b.run)(Box::new(move || {
            if let Some(r) = router.upgrade() {
                work(&r);
            }
        }));
        true
    }

    pub fn on_incoming(&self, hook: impl Fn(&Message) -> IncomingVerdict + Send + Sync + 'static) {
        *self.incoming.write().unwrap() = Some(Arc::new(hook));
    }

    pub fn on_sent(&self, listener: impl Fn(&Message) + Send + Sync + 'static) {
        self.sent.write().unwrap().push(Arc::new(listener));
    }

    // ---- addressing ----

    /// Resolves a recipient address to a mailbox id, or a refusal reason.
    pub fn resolve(&self, sender: &str, to: &str, allow_cross_project: bool) -> Result<String, String> {
        let to = to.trim();
        let sessions = self.dir.sessions();
        if sessions.iter().any(|s| s.id == to) || is_automation(to) || ["human", "owner", "user"].iter().any(|h| to.eq_ignore_ascii_case(h)) {
            return Ok(to.to_string());
        }
        let sender_project = sessions.iter().find(|s| s.id == sender).and_then(|s| s.project_id.clone());
        if to.eq_ignore_ascii_case(STARTER) {
            return self.dir.starter_of(sender).ok_or_else(|| "no starter recorded for your ticket (it was not started from a session)".to_string());
        }
        // Agent profile id: its live session, else the newest resumable one.
        let mut of_agent: Vec<&SessionInfo> = sessions.iter().filter(|s| s.agent_id.as_deref() == Some(to)).collect();
        if !of_agent.is_empty() {
            if let Some(live) = of_agent.iter().find(|s| s.live) {
                return Ok(live.id.clone());
            }
            of_agent.sort_by_key(|s| std::cmp::Reverse(s.last_active));
            return of_agent
                .iter()
                .find(|s| s.resumable)
                .map(|s| s.id.clone())
                .ok_or_else(|| format!("agent {to} has no running session — start it first"));
        }
        if let Some((role, key)) = to.split_once('@') {
            let projects = self.dir.projects();
            let hits: Vec<&ProjectRef> = projects.iter().filter(|p| p.id.eq_ignore_ascii_case(key) || p.key.eq_ignore_ascii_case(key)).collect();
            let project = match hits.len() {
                0 => return Err(format!("no project '{key}'")),
                1 => hits[0],
                _ => return Err(format!("project '{key}' is ambiguous: {}", hits.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", "))),
            };
            if sender_project.as_deref().is_some_and(|sp| sp != project.id) && !allow_cross_project {
                return Err(format!(
                    "cross-project mail refused: '{to}' is in project {} and you are in {}; pass allowCrossProject (--cross-project) to send anyway",
                    project.key,
                    sender_project.unwrap_or_default()
                ));
            }
            return Self::pick_role(&sessions, role, Some(&project.id), &format!("no live {role} session in project {}", project.key), &format!("project {}", project.key));
        }
        Self::pick_role(&sessions, to, sender_project.as_deref(), &format!("no {to} agent in this project"), "this project")
    }

    fn pick_role(sessions: &[SessionInfo], role: &str, project: Option<&str>, none: &str, scope: &str) -> Result<String, String> {
        let hits: Vec<&SessionInfo> = sessions
            .iter()
            .filter(|s| s.role.as_deref().is_some_and(|r| r.eq_ignore_ascii_case(role)) && (project.is_none() || s.project_id.as_deref() == project))
            .collect();
        let live: Vec<&&SessionInfo> = hits.iter().filter(|s| s.live).collect();
        let pool: Vec<&SessionInfo> = if live.is_empty() { hits.clone() } else { live.into_iter().copied().collect() };
        let mut agents: Vec<String> = pool.iter().map(|s| s.agent_id.clone().unwrap_or_else(|| s.id.clone())).collect();
        agents.sort();
        agents.dedup();
        match agents.len() {
            0 => Err(none.to_string()),
            1 => {
                let mut p = pool;
                p.sort_by_key(|s| (std::cmp::Reverse(s.live), std::cmp::Reverse(s.last_active)));
                Ok(p[0].id.clone())
            }
            _ => Err(format!("multiple {role} agents in {scope}: {}", agents.join(", "))),
        }
    }

    // ---- send ----

    /// Resolves, guards and stores; the hook and the delivery (subject to the wake policy) follow.
    pub fn send(&self, request: &MailSendRequest, automation: bool) -> MailResult {
        let mut req = request.clone();
        if req.reply_to.as_deref().map(str::trim).is_none_or(str::is_empty) {
            match self.resolve(&req.from, &req.to, req.allow_cross_project) {
                Ok(to) => req.to = to,
                Err(reason) => return MailResult::Refused(reason),
            }
            if let Some(reason) = self.cross_project_refusal(&req) {
                return MailResult::Refused(reason);
            }
            if request.to.trim().eq_ignore_ascii_case(STARTER) {
                let unread = self.mailbox.claim_queued(&[req.from.as_str()]);
                if !unread.is_empty() {
                    let mails = unread.iter().map(|m| render::render(m, self.is_session(&m.from), None)).collect::<Vec<_>>().join("\n\n---\n\n");
                    return MailResult::Refused(format!("Not sent: mail reached you while you worked. Read it, act on it, then report again.\n\n{mails}"));
                }
            }
        }
        let result = self.mailbox.send_held(&req, automation);
        if let MailResult::Sent(m) = &result {
            self.after_send(m);
        }
        result
    }

    /// MAIL-ACTOR-1: sends as `caller`, the one identity every surface (frame, HTTP, MCP) resolves. An empty `from`
    /// is the caller; automation (`system`, `trigger:<id>`) is decided by the sender, never by the surface.
    pub fn send_as(&self, caller: &str, request: &MailSendRequest) -> MailResult {
        let mut req = request.clone();
        if req.from.trim().is_empty() {
            req.from = caller.to_string();
        }
        let automation = is_automation(&req.from);
        self.send(&req, automation)
    }

    /// MAIL-ACTOR-1: `caller` reads a message (id or unique prefix). Only the recipient's read clears its unread; the
    /// owner's read is the Mail tab's (any message to a human becomes read). Anyone else gets the message unchanged.
    pub fn read_as(&self, caller: &str, id: &str) -> Result<Message, String> {
        let m = self.mailbox.find(id)?.ok_or_else(|| format!("unknown or unreadable message '{id}'"))?;
        let read = if caller == crate::mail::unit::OWNER {
            self.mailbox.mark_read_by_owner(&m.id)
        } else if caller == m.to {
            self.mailbox.mark_read(&m.id)
        } else {
            Some(m.clone())
        };
        read.ok_or_else(|| format!("unknown or unreadable message '{id}'"))
    }

    pub fn fan_out(&self, request: &MailFanOutRequest, automation: bool) -> FanOutResult {
        let mut req = request.clone();
        let mut resolved = Vec::new();
        for r in &request.recipients {
            match self.resolve(&req.from, r, false) {
                Ok(id) => resolved.push(id),
                Err(reason) => return FanOutResult::Refused(reason),
            }
        }
        req.recipients = resolved;
        let result = self.mailbox.fan_out_held(&req, automation);
        if let FanOutResult::Sent(ms) = &result {
            for m in ms {
                self.after_send(m);
            }
        }
        result
    }

    fn cross_project_refusal(&self, req: &MailSendRequest) -> Option<String> {
        if req.allow_cross_project {
            return None;
        }
        let from = self.dir.session(&req.from)?;
        let to = self.dir.session(&req.to)?;
        let (fp, tp) = (from.project_id.as_deref()?, to.project_id.as_deref()?);
        if fp == tp {
            return None;
        }
        let pair = self.dir.starter_of(&from.id).as_deref() == Some(to.id.as_str()) || self.dir.starter_of(&to.id).as_deref() == Some(from.id.as_str());
        (!pair).then(|| format!("cross-project mail refused: session {} is in project {tp} and you are in {fp}; pass allowCrossProject (--cross-project) to send anyway", to.id))
    }

    fn after_send(&self, m: &Message) {
        for l in self.sent.read().unwrap().clone() {
            l(m);
        }
        // The owner reads in the inbox: no hook and no turn to wait for, and the sender is told DELIVERED (MSG-DROP-1).
        if m.to_owner() || self.background.read().unwrap().is_none() {
            return self.arrive(m);
        }
        let first = {
            let mut g = self.arriving.lock().unwrap();
            let working = g.contains_key(&m.to);
            g.entry(m.to.clone()).or_default().push_back(m.clone());
            !working
        };
        if first {
            let to = m.to.clone();
            self.later(move |r| r.work_off(&to));
        }
    }

    /// Takes the stored mails of one receiver through the hook and the delivery, oldest first, until none is left.
    fn work_off(&self, to: &str) {
        loop {
            let next = {
                let mut g = self.arriving.lock().unwrap();
                let next = g.get_mut(to).and_then(VecDeque::pop_front);
                if next.is_none() {
                    g.remove(to);
                }
                next
            };
            let Some(m) = next else { return };
            if catch_unwind(AssertUnwindSafe(|| self.arrive(&m))).is_err() {
                infantry_core::ilog!(warn, "[infantry] mail {} to {to}: its hook or delivery broke off; the mail stays queued and is tried again", m.short_id());
            }
        }
    }

    /// One stored (held) mail: the hook, then the delivery.
    fn arrive(&self, m: &Message) {
        let hook = self.incoming.read().unwrap().clone();
        let held = Held(&self.mailbox, &m.id);
        if let Some(h) = hook {
            match h(m) {
                IncomingVerdict::Handled => {
                    self.mailbox.mark_handled(&m.id);
                    return;
                }
                // The script rewrote this one mail: only it is delivered by the turn. It stays held until it is marked, so no
                // pump sends its original text as well; other mail waiting for the session keeps waiting for its own turn.
                IncomingVerdict::Replace(text) => {
                    if self.deliverable_now(&m.to) && self.turns.inject(&m.to, &text, &render::origin_of(m, self.is_session(&m.from))).is_ok() {
                        self.mailbox.mark_delivered(&m.id);
                    }
                    return;
                }
                IncomingVerdict::Pass => {}
            }
        }
        drop(held);
        self.pump(&m.to);
    }

    fn deliverable_now(&self, session: &str) -> bool {
        self.dir.session(session).is_some_and(|s| !s.busy)
    }

    fn is_session(&self, id: &str) -> bool {
        self.dir.session(id).is_some()
    }

    // ---- delivery ----

    /// Delivers what may be delivered to `recipient` now. Re-entrant calls for the same session are dropped.
    pub fn pump(&self, recipient: &str) {
        if !self.pumping.lock().unwrap().insert(recipient.to_string()) {
            return;
        }
        let _running = Pumping(&self.pumping, recipient);
        let delivery = Delivery { router: self, now: self.mailbox.now(), cfg: (self.config)() };
        self.mailbox.deliver_queued(recipient, &delivery);
        // Mail addressed to the session's agent id waits in that queue too.
        if let Some(agent) = self.dir.session(recipient).and_then(|s| s.agent_id) {
            if agent != recipient {
                self.mailbox.deliver_queued(&agent, &AgentQueue { inner: &delivery, session: recipient });
            }
        }
    }

    /// A session's turn ended: deliver what waited for it.
    pub fn session_idle(&self, session: &str) {
        self.pump(session);
    }

    /// Scheduler tick: pumps every recipient with queued mail, so debounce windows and the hard wake bound apply.
    pub fn tick(&self) {
        // Only the recipient ids, never a copy of every message (RUST-BUG e0c433c9: that clone ran out of memory).
        // INFANTRY-MAIL-1: side by side, so a session that hangs while it takes its mail holds up nobody else's.
        for r in self.mailbox.queued_recipients() {
            let to = r.clone();
            if !self.later(move |me| me.pump(&to)) {
                self.pump(&r);
            }
        }
    }

    /// Open needs-input signals whose sender is at rest (a busy sender is still working, not waiting).
    pub fn waiting(&self) -> Vec<WaitingOn> {
        self.mailbox.waiting().into_iter().filter(|w| !self.dir.session(&w.session).is_some_and(|s| s.busy)).collect()
    }

    fn is_bg_final(&self, m: &Message) -> bool {
        m.from.eq_ignore_ascii_case(SYSTEM) && m.thread_id.starts_with("bg:") && self.bg_final.is_match(&m.subject)
    }
}

struct Delivery<'a> {
    router: &'a MailRouter,
    now: i64,
    cfg: RouterConfig,
}

impl Delivery<'_> {
    fn deliver_to(&self, session_id: &str, message: &Message, rest: &[Message]) -> DeliveryOutcome {
        let r = self.router;
        let Some(s) = r.dir.session(session_id) else {
            // MSG-DROP-1: the owner reads in the inbox and never takes a turn, so being stored there IS delivery: the
            // message and every other one queued for the owner are DELIVERED (unread), never left QUEUED forever.
            if message.to_owner() {
                return DeliveryOutcome::Delivered { also_delivered: rest.iter().map(|m| m.id.clone()).collect() };
            }
            return if is_automation(&message.to) {
                DeliveryOutcome::Retry("read in the inbox".into())
            } else {
                DeliveryOutcome::Failed(format!("unknown recipient session '{}'", message.to))
            };
        };
        if s.busy {
            return DeliveryOutcome::Retry(format!("recipient '{}' has a run in flight", s.id));
        }
        if !s.live && !s.resumable {
            return DeliveryOutcome::Failed(format!("session '{}' has ended and cannot be resumed", s.id));
        }
        let folded: Vec<&Message> = rest.iter().take(self.cfg.coalesce_max).collect();
        let mut batch = vec![message];
        batch.extend(folded.iter().copied());
        let text = render::turn_text(&batch, self.cfg.delivery_mode, &|id| r.is_session(id), self.cfg.automation_footer.as_deref());
        match r.turns.inject(&s.id, &text, &render::origin_of(message, r.is_session(&message.from))) {
            Ok(()) => DeliveryOutcome::Delivered { also_delivered: folded.iter().map(|m| m.id.clone()).collect() },
            Err(e) => DeliveryOutcome::Retry(e),
        }
    }
}

impl MailDelivery for Delivery<'_> {
    fn deliver(&self, message: &Message, rest: &[Message]) -> DeliveryOutcome {
        self.deliver_to(&message.to, message, rest)
    }

    fn wakes(&self, m: &Message) -> bool {
        // MSG-DROP-1: owner mail wakes nobody, so no debounce holds it back from the inbox.
        if m.to_owner() {
            return true;
        }
        let age = self.now - m.sent_at;
        if age >= self.cfg.wake_max_ms {
            return true;
        }
        let by_mode = match self.cfg.wake_mode {
            WakeMode::Never => false,
            WakeMode::All => true,
            WakeMode::Real => !is_automation(&m.from) || self.router.is_bg_final(m),
        };
        by_mode && age >= self.cfg.wake_debounce_ms
    }
}

struct AgentQueue<'a, 'b> {
    inner: &'a Delivery<'b>,
    session: &'a str,
}

impl MailDelivery for AgentQueue<'_, '_> {
    fn deliver(&self, message: &Message, rest: &[Message]) -> DeliveryOutcome {
        self.inner.deliver_to(self.session, message, rest)
    }
    fn wakes(&self, m: &Message) -> bool {
        self.inner.wakes(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::mailbox::{tests::mailbox, MailLimits};
    use crate::mail::message::MessageState;
    use std::sync::atomic::Ordering;

    #[derive(Default)]
    struct Dir(Mutex<Vec<SessionInfo>>);
    impl SessionDirectory for Dir {
        fn sessions(&self) -> Vec<SessionInfo> {
            self.0.lock().unwrap().clone()
        }
        fn projects(&self) -> Vec<ProjectRef> {
            vec![ProjectRef { id: "p1".into(), key: "alpha".into() }, ProjectRef { id: "p2".into(), key: "beta".into() }]
        }
        fn starter_of(&self, s: &str) -> Option<String> {
            (s == "w").then(|| "pm".to_string())
        }
    }
    #[derive(Default)]
    struct Turns(Mutex<Vec<(String, String)>>);
    impl TurnSink for Turns {
        fn inject(&self, s: &str, t: &str, _o: &MessageOrigin) -> Result<(), String> {
            self.0.lock().unwrap().push((s.into(), t.into()));
            Ok(())
        }
    }

    fn s(id: &str, p: &str, role: &str, busy: bool) -> SessionInfo {
        SessionInfo { id: id.into(), project_id: Some(p.into()), role: Some(role.into()), live: true, busy, ..Default::default() }
    }

    #[test]
    fn addresses_wakes_and_guards() {
        let (mb, clock) = mailbox(MailLimits::default());
        let dir = Arc::new(Dir::default());
        *dir.0.lock().unwrap() = vec![s("pm", "p1", "pm", false), s("w", "p2", "dev", false), s("d", "p1", "dev", true), s("q", "p2", "qa", false)];
        let turns = Arc::new(Turns::default());
        let cfg = RouterConfig { wake_debounce_ms: 0, ..Default::default() };
        let r = MailRouter::new(mb.clone(), dir.clone(), turns.clone(), Arc::new(move || cfg.clone()));
        assert_eq!(r.resolve("pm", "dev", false).unwrap(), "d");
        assert_eq!(r.resolve("w", "starter", false).unwrap(), "pm");
        assert!(r.resolve("pm", "qa@beta", false).unwrap_err().starts_with("cross-project mail refused"));
        assert_eq!(r.resolve("pm", "qa@beta", true).unwrap(), "q");
        // A worker may mail its starter across projects; anyone else is refused.
        assert!(matches!(r.send(&MailSendRequest { from: "w".into(), to: "starter".into(), body: "done".into(), ..Default::default() }, false), MailResult::Sent(_)));
        assert_eq!(turns.0.lock().unwrap().len(), 1);
        let MailResult::Refused(why) = r.send(&MailSendRequest { from: "q".into(), to: "pm".into(), body: "x".into(), ..Default::default() }, false) else { panic!() };
        assert!(why.starts_with("cross-project mail refused"));
        // A busy recipient keeps its mail queued until its turn ends.
        r.send(&MailSendRequest { from: "pm".into(), to: "d".into(), body: "go".into(), ..Default::default() }, false);
        assert_eq!(mb.pending_count("d"), 1);
        dir.0.lock().unwrap()[2].busy = false;
        r.session_idle("d");
        assert_eq!(mb.pending_count("d"), 0);
        // Under "real", automation mail rides until the hard bound.
        r.send(&MailSendRequest { from: "system".into(), to: "pm".into(), subject: "note".into(), body: "x".into(), ..Default::default() }, true);
        assert_eq!(mb.pending_count("pm"), 1);
        assert_eq!(mb.queued_recipients(), vec!["pm".to_string()]);
        clock.fetch_add(120_000, Ordering::SeqCst);
        r.tick();
        assert_eq!(mb.pending_count("pm"), 0);
        assert!(mb.queued_recipients().is_empty());
        assert!(mb.all().iter().all(|m| m.state != MessageState::Queued));
    }

    /// MSG-DROP-1: mail to the human (`user`, `owner`, `human`) is in the owner's inbox the moment it is stored, so it
    /// is DELIVERED at once (nobody takes a turn) under the production wake policy; it never sits QUEUED, so the sender
    /// is not told "QUEUED" forever and the tick does not re-pump the owner's whole backlog every few seconds.
    #[test]
    fn mail_to_the_owner_is_delivered_at_once_not_left_queued() {
        let (mb, clock) = mailbox(MailLimits::default());
        let dir = Arc::new(Dir::default());
        *dir.0.lock().unwrap() = vec![s("pm", "p1", "pm", false)];
        let turns = Arc::new(Turns::default());
        let r = MailRouter::new(mb.clone(), dir, turns.clone(), Arc::new(RouterConfig::default));
        for to in ["user", "owner", "Human"] {
            let MailResult::Sent(m) = r.send(&MailSendRequest { from: "pm".into(), to: to.into(), body: "status".into(), ..Default::default() }, false) else { panic!("{to}") };
            let now = mb.message(&m.id).unwrap();
            assert_eq!(now.state, MessageState::Delivered, "mail to {to} must be delivered at once");
            assert!(now.delivered_at.is_some() && !now.read(), "delivered, still unread for the owner");
        }
        // A reply to the owner's own mail (recipient inherited from the original) is delivered the same way.
        let MailResult::Sent(o) = r.send_as(crate::mail::unit::OWNER, &MailSendRequest { to: "pm".into(), body: "how is it going?".into(), ..Default::default() }) else { panic!() };
        let MailResult::Sent(re) = r.send(&MailSendRequest { from: "pm".into(), to: "ignored".into(), reply_to: Some(o.id.clone()), body: "fine".into(), ..Default::default() }, false) else { panic!() };
        assert_eq!(re.to, "owner");
        assert_eq!(mb.message(&re.id).unwrap().state, MessageState::Delivered);
        // Nothing is left for the tick, and the owner never took a turn.
        clock.fetch_add(600_000, Ordering::SeqCst);
        r.tick();
        assert!(mb.queued_recipients().iter().all(|q| q == "pm"), "only the pm's mail may still wait: {:?}", mb.queued_recipients());
        assert!(turns.0.lock().unwrap().iter().all(|(s, _)| s == "pm"), "the owner never takes a turn");
    }

    /// MSG-DROP-1: A -> B while B is busy, then B's reply -> A while A is idle, under the production wake policy (20 s
    /// debounce): each reaches its console once the debounce passed and the recipient is free, and nothing stays QUEUED.
    #[test]
    fn a_reply_to_a_busy_then_idle_session_reaches_it() {
        let (mb, clock) = mailbox(MailLimits::default());
        let dir = Arc::new(Dir::default());
        *dir.0.lock().unwrap() = vec![s("a", "p1", "pm", false), s("b", "p1", "dev", true)];
        let turns = Arc::new(Turns::default());
        let r = MailRouter::new(mb.clone(), dir.clone(), turns.clone(), Arc::new(RouterConfig::default));
        let MailResult::Sent(ab) = r.send(&MailSendRequest { from: "a".into(), to: "b".into(), body: "do x".into(), ..Default::default() }, false) else { panic!() };
        // B's turn ends inside the debounce window: the idle pump leaves it for the tick, which delivers it later.
        dir.0.lock().unwrap()[1].busy = false;
        r.session_idle("b");
        assert_eq!(mb.message(&ab.id).unwrap().state, MessageState::Queued);
        clock.fetch_add(20_000, Ordering::SeqCst);
        r.tick();
        assert_eq!(mb.message(&ab.id).unwrap().state, MessageState::Delivered);
        let MailResult::Sent(ba) = r.send(&MailSendRequest { from: "b".into(), to: "x".into(), reply_to: Some(ab.id.clone()), body: "done x".into(), ..Default::default() }, false) else { panic!() };
        assert_eq!(ba.to, "a");
        clock.fetch_add(20_000, Ordering::SeqCst);
        r.tick();
        assert_eq!(mb.message(&ba.id).unwrap().state, MessageState::Delivered);
        let to_a: Vec<String> = turns.0.lock().unwrap().iter().filter(|(s, _)| s == "a").map(|(_, t)| t.clone()).collect();
        assert!(to_a.iter().any(|t| t.contains("done x")), "a's console got the reply: {to_a:?}");
        assert!(mb.queued_recipients().is_empty());
    }

    fn router_at(sessions: Vec<SessionInfo>) -> (Arc<Mailbox>, Arc<std::sync::atomic::AtomicI64>, Arc<Dir>, Arc<Turns>, MailRouter) {
        let (mb, clock) = mailbox(MailLimits::default());
        let dir = Arc::new(Dir::default());
        *dir.0.lock().unwrap() = sessions;
        let turns = Arc::new(Turns::default());
        let r = MailRouter::new(mb.clone(), dir.clone(), turns.clone(), Arc::new(RouterConfig::default));
        (mb, clock, dir, turns, r)
    }

    fn delivered_text(turns: &Turns, to: &str) -> String {
        turns.0.lock().unwrap().iter().filter(|(s, _)| s == to).map(|(_, t)| t.clone()).collect::<Vec<_>>().join("\n")
    }

    /// MSG-DROP-1 trigger: cross-project mail. Every case is either delivered or refused with a reason the sender
    /// sees; none is stored and then silently lost.
    #[test]
    fn cross_project_mail_is_delivered_or_refused_never_lost() {
        // "w" (p2) was started by "pm" (p1): the starter pair may mail both ways; "q" (p2) is a stranger to p1.
        let (mb, clock, _dir, turns, r) = router_at(vec![s("pm", "p1", "pm", false), s("w", "p2", "dev", false), s("q", "p2", "qa", false)]);
        let MailResult::Sent(up) = r.send(&MailSendRequest { from: "w".into(), to: "pm".into(), body: "report up".into(), ..Default::default() }, false) else { panic!() };
        let MailResult::Sent(down) = r.send(&MailSendRequest { from: "pm".into(), to: "w".into(), body: "go on".into(), ..Default::default() }, false) else { panic!() };
        let MailResult::Refused(why) = r.send(&MailSendRequest { from: "q".into(), to: "pm".into(), body: "hi".into(), ..Default::default() }, false) else { panic!() };
        assert!(why.starts_with("cross-project mail refused"), "{why}");
        let MailResult::Refused(why) = r.send(&MailSendRequest { from: "pm".into(), to: "qa@beta".into(), body: "hi".into(), ..Default::default() }, false) else { panic!() };
        assert!(why.starts_with("cross-project mail refused"), "{why}");
        let MailResult::Sent(flagged) = r.send(&MailSendRequest { from: "pm".into(), to: "qa@beta".into(), body: "flagged".into(), allow_cross_project: true, ..Default::default() }, false) else { panic!() };
        // A reply across projects follows its thread (no address check): q answers pm's flagged mail.
        clock.fetch_add(20_000, Ordering::SeqCst);
        r.tick();
        let MailResult::Sent(reply) = r.send(&MailSendRequest { from: "q".into(), to: "x".into(), reply_to: Some(flagged.id.clone()), body: "answer across".into(), ..Default::default() }, false) else { panic!() };
        clock.fetch_add(20_000, Ordering::SeqCst);
        r.tick();
        for m in [&up, &down, &flagged, &reply] {
            let st = mb.message(&m.id).unwrap();
            assert!(st.delivered_at.is_some() && matches!(st.state, MessageState::Delivered | MessageState::Answered), "{} -> {}: {:?}", m.from, m.to, st.state);
        }
        assert!(delivered_text(&turns, "pm").contains("answer across"));
        assert_eq!(mb.all().len(), 4, "refused mail is never stored");
    }

    /// MSG-DROP-1 trigger: long replies. A 200 KB body is stored and handed to the console whole: no size cap cuts it.
    #[test]
    fn a_long_reply_is_delivered_whole() {
        let (mb, clock, _dir, turns, r) = router_at(vec![s("a", "p1", "pm", false), s("b", "p1", "dev", false)]);
        let body = format!("BEGIN {} END", "x".repeat(200_000));
        let MailResult::Sent(m) = r.send(&MailSendRequest { from: "b".into(), to: "a".into(), body: body.clone(), ..Default::default() }, false) else { panic!() };
        clock.fetch_add(20_000, Ordering::SeqCst);
        r.tick();
        let stored = mb.message(&m.id).unwrap();
        assert_eq!(stored.state, MessageState::Delivered);
        assert_eq!(stored.body.len(), body.len());
        let text = delivered_text(&turns, "a");
        assert!(text.contains(&body), "the console got the whole body ({} of {} chars)", text.len(), body.len());
    }

    /// MSG-DROP-1 trigger: replies off-thread (no replyTo, an explicit new thread, past the thread ceiling) all reach
    /// the sender; a replyTo past the ceiling and a burst past the sender limit are REFUSED with a reason, not lost.
    #[test]
    fn off_thread_replies_reach_the_sender_and_limits_refuse_loudly() {
        let (mb, clock, _dir, turns, r) = router_at(vec![s("a", "p1", "pm", false), s("b", "p1", "dev", false)]);
        let MailResult::Sent(ask) = r.send(&MailSendRequest { from: "a".into(), to: "b".into(), body: "question".into(), ..Default::default() }, false) else { panic!() };
        let MailResult::Sent(plain) = r.send(&MailSendRequest { from: "b".into(), to: "a".into(), body: "answer, no replyTo".into(), ..Default::default() }, false) else { panic!() };
        let MailResult::Sent(fresh) = r.send(&MailSendRequest { from: "b".into(), to: "a".into(), thread_id: Some("topic:other".into()), body: "answer, new thread".into(), ..Default::default() }, false) else { panic!() };
        assert_eq!(plain.thread_id, ask.thread_id, "no replyTo between the same pair lands in their thread");
        assert_ne!(fresh.thread_id, ask.thread_id);
        clock.fetch_add(20_000, Ordering::SeqCst);
        r.tick();
        for m in [&plain, &fresh] {
            assert_eq!(mb.message(&m.id).unwrap().state, MessageState::Delivered);
        }
        let text = delivered_text(&turns, "a");
        assert!(text.contains("answer, no replyTo") && text.contains("answer, new thread"), "{text}");
        // The sender limit (12 per 10 min by default): the 13th mail in the window is refused with the setting to change.
        let mut refused = None;
        for i in 0..20 {
            if let MailResult::Refused(why) = r.send(&MailSendRequest { from: "b".into(), to: "a".into(), body: format!("burst {i}"), ..Default::default() }, false) {
                refused = Some((i, why));
                break;
            }
        }
        let (at, why) = refused.expect("the sender limit refuses");
        assert!(why.starts_with("rate limit") && why.contains("NOT sent"), "{why}");
        assert_eq!(at, 10, "b already sent 2 of its 12");
        // Past the thread ceiling a plain mail rolls into a fresh thread; a replyTo into the full thread is refused.
        let (mb2, _c, _d, _t, r2) = router_at(vec![s("a", "p1", "pm", false), s("b", "p1", "dev", true)]);
        let mut last = None;
        for i in 0..60 {
            let from = if i % 2 == 0 { "a" } else { "b" };
            let to = if i % 2 == 0 { "b" } else { "a" };
            mb2.send(&MailSendRequest { from: from.into(), to: to.into(), body: format!("m{i}"), ..Default::default() }, true);
            last = mb2.all().last().cloned();
        }
        let full = last.unwrap();
        let MailResult::Sent(rolled) = r2.send(&MailSendRequest { from: "b".into(), to: "a".into(), body: "after the ceiling".into(), ..Default::default() }, false) else { panic!() };
        assert_ne!(rolled.thread_id, full.thread_id);
        let MailResult::Refused(why) = r2.send(&MailSendRequest { from: "a".into(), to: "x".into(), reply_to: Some(full.id.clone()), body: "reply into the full thread".into(), ..Default::default() }, false) else { panic!() };
        assert!(why.starts_with("conversation ceiling reached"), "{why}");
    }

    /// MSG-DROP-1: mail still QUEUED when the daemon stops is loaded again and delivered after the restart.
    #[test]
    fn queued_mail_survives_a_restart_and_is_delivered() {
        use crate::mail::store::MemoryMailStore;
        let store: Arc<dyn crate::mail::store::MailStore> = Arc::new(MemoryMailStore::default());
        let mk = || Arc::new(Mailbox::with(store.clone(), Arc::new(MailLimits::default), Arc::new(|| 1_000_000), Arc::new(|| uuid::Uuid::new_v4().to_string())));
        let dir = Arc::new(Dir::default());
        *dir.0.lock().unwrap() = vec![s("a", "p1", "pm", false), s("b", "p1", "dev", true)];
        let before = mk();
        let r = MailRouter::new(before.clone(), dir.clone(), Arc::new(Turns::default()), Arc::new(RouterConfig::default));
        let MailResult::Sent(m) = r.send(&MailSendRequest { from: "b".into(), to: "a".into(), body: "report".into(), ..Default::default() }, false) else { panic!() };
        dir.0.lock().unwrap()[0].busy = true;
        drop(r);
        let after = mk();
        after.load();
        assert_eq!(after.message(&m.id).unwrap().state, MessageState::Queued);
        let later = Arc::new(Mailbox::with(store.clone(), Arc::new(MailLimits::default), Arc::new(|| 1_000_000 + 120_000), Arc::new(|| uuid::Uuid::new_v4().to_string())));
        later.load();
        dir.0.lock().unwrap()[0].busy = false;
        let turns = Arc::new(Turns::default());
        let r2 = MailRouter::new(later.clone(), dir, turns.clone(), Arc::new(RouterConfig::default));
        r2.tick();
        assert_eq!(later.message(&m.id).unwrap().state, MessageState::Delivered);
        assert_eq!(turns.0.lock().unwrap().len(), 1);
    }

    /// MAIL-ACTOR-1: a session reading another session's mail (the `mail_read` frame) leaves it unread for its recipient.
    #[test]
    fn third_party_read_keeps_the_recipients_unread() {
        use crate::mail::unit::MailUnit;
        use infantry_core::frames::{Envelope, FrameCtx, FrameUnit};
        let (mb, _clock) = mailbox(MailLimits::default());
        let dir = Arc::new(Dir::default());
        *dir.0.lock().unwrap() = vec![s("pm", "p1", "pm", false), s("d", "p1", "dev", false), s("x", "p1", "qa", false)];
        let cfg = RouterConfig { wake_debounce_ms: 0, ..Default::default() };
        let r = Arc::new(MailRouter::new(mb.clone(), dir, Arc::new(Turns::default()), Arc::new(move || cfg.clone())));
        let MailResult::Sent(m) = r.send(&MailSendRequest { from: "pm".into(), to: "d".into(), body: "go".into(), ..Default::default() }, false) else { panic!() };
        assert_eq!(mb.message(&m.id).unwrap().state, MessageState::Delivered);
        let unit = MailUnit::new(r.clone());
        let ctx = FrameCtx { conn_id: 1, owner: true, bus: Default::default() };
        let mut env = Envelope::new(infantry_protocol::frames::MAIL_READ, m.id.clone());
        env.session_id = Some("x".into());
        unit.handle(&env, &ctx).ok().unwrap();
        assert_eq!(mb.message(&m.id).unwrap().state, MessageState::Delivered, "a third party's read must not clear d's unread");
        // The recipient's own read does.
        assert_eq!(r.read_as("d", &m.id).unwrap().state, MessageState::Read);
        // The sender is never refused, and the owner's read is the owner's (the Mail tab).
        let MailResult::Sent(m2) = r.send(&MailSendRequest { from: "pm".into(), to: "d".into(), body: "two".into(), ..Default::default() }, false) else { panic!() };
        assert_eq!(r.read_as("pm", &m2.id).unwrap().state, MessageState::Delivered);
        assert_eq!(r.read_as(crate::mail::unit::OWNER, &m2.id).unwrap().state, MessageState::Read);
        assert!(r.read_as("d", "nope").is_err());
        // send_as: an empty from is the caller; the owner's mail is not automation.
        let MailResult::Sent(o) = r.send_as(crate::mail::unit::OWNER, &MailSendRequest { to: "d".into(), body: "hi".into(), ..Default::default() }) else { panic!() };
        assert_eq!(o.from, "owner");
        let MailResult::Sent(sy) = r.send_as("system", &MailSendRequest { to: "pm".into(), body: "n".into(), ..Default::default() }) else { panic!() };
        assert_eq!(sy.from, "system");
    }

    fn in_threads(r: &Arc<MailRouter>) {
        r.run_in_background(|job| {
            std::thread::spawn(job);
        });
    }

    /// A console that never takes a turn back for one session, and works for the others.
    struct StuckFor(&'static str, Mutex<std::sync::mpsc::Receiver<()>>, Turns);
    impl TurnSink for StuckFor {
        fn inject(&self, s: &str, t: &str, o: &MessageOrigin) -> Result<(), String> {
            if s == self.0 {
                let _ = self.1.lock().unwrap().recv();
            }
            self.2.inject(s, t, o)
        }
    }

    /// INFANTRY-MAIL-1: one session that hangs while it takes its mail does not hold up the mail of every other one.
    #[test]
    fn a_stuck_receiver_does_not_hold_up_the_others() {
        let (mb, clock) = mailbox(MailLimits::default());
        let dir = Arc::new(Dir::default());
        *dir.0.lock().unwrap() = vec![s("pm", "p1", "pm", false), s("b", "p1", "dev", false), s("c", "p1", "qa", false)];
        let (free, stuck) = std::sync::mpsc::channel::<()>();
        let turns = Arc::new(StuckFor("b", Mutex::new(stuck), Turns::default()));
        let r = Arc::new(MailRouter::new(mb.clone(), dir, turns.clone(), Arc::new(RouterConfig::default)));
        in_threads(&r);
        for to in ["b", "c"] {
            r.send(&MailSendRequest { from: "pm".into(), to: to.into(), body: format!("go {to}"), ..Default::default() }, false);
        }
        clock.fetch_add(20_000, Ordering::SeqCst);
        let ticking = { let r = r.clone(); std::thread::spawn(move || r.tick()) };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while mb.pending_count("c") > 0 && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let left = mb.pending_count("c");
        free.send(()).unwrap();
        ticking.join().unwrap();
        assert_eq!(left, 0, "c's mail waited for b's hang");
    }

    /// INFANTRY-MAIL-1: while the mail.incoming hook still looks at a sender's first mail, the second one waits for it.
    #[test]
    fn a_later_mail_waits_for_the_hook_on_the_earlier_one() {
        let (mb, _clock) = mailbox(MailLimits::default());
        let dir = Arc::new(Dir::default());
        *dir.0.lock().unwrap() = vec![s("pm", "p1", "pm", false), s("b", "p1", "dev", false)];
        let turns = Arc::new(Turns::default());
        let cfg = RouterConfig { wake_debounce_ms: 0, ..Default::default() };
        let r = Arc::new(MailRouter::new(mb.clone(), dir, turns.clone(), Arc::new(move || cfg.clone())));
        in_threads(&r);
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let (entered, in_hook) = std::sync::mpsc::channel::<()>();
        let (gate, entered) = (Mutex::new(gate), Mutex::new(entered));
        r.on_incoming(move |m| {
            if m.body == "one" {
                entered.lock().unwrap().send(()).unwrap();
                let _ = gate.lock().unwrap().recv();
            }
            IncomingVerdict::Pass
        });
        let mail = |b: &str| MailSendRequest { from: "pm".into(), to: "b".into(), body: b.into(), ..Default::default() };
        let first = { let (r, m) = (r.clone(), mail("one")); std::thread::spawn(move || r.send(&m, false)) };
        in_hook.recv().unwrap();
        r.send(&mail("two"), false);
        r.tick();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let early = delivered_text(&turns, "b");
        go.send(()).unwrap();
        first.join().unwrap();
        assert!(!early.contains("two"), "the second mail overtook the first: {early}");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while mb.pending_count("b") > 0 && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let text = delivered_text(&turns, "b");
        assert!(text.find("\n\none") < text.find("\n\ntwo") && text.contains("\n\none"), "in the order sent: {text}");
    }

    /// INFANTRY-MAIL-1: the sender has its answer while the hook still works on the mail; a hook that breaks off loses no mail.
    #[test]
    fn a_send_is_answered_before_the_hook_is_done() {
        let (mb, _clock) = mailbox(MailLimits::default());
        let dir = Arc::new(Dir::default());
        *dir.0.lock().unwrap() = vec![s("pm", "p1", "pm", false), s("b", "p1", "dev", false)];
        let turns = Arc::new(Turns::default());
        let cfg = RouterConfig { wake_debounce_ms: 0, ..Default::default() };
        let r = Arc::new(MailRouter::new(mb.clone(), dir, turns.clone(), Arc::new(move || cfg.clone())));
        in_threads(&r);
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        r.on_incoming(move |_| {
            gate.lock().unwrap().recv().unwrap();
            panic!("the hook broke off (part of the test)");
        });
        // The hook waits for `go`, which is only sent after send returned: a send that waited for it would hang here.
        let MailResult::Sent(m) = r.send(&MailSendRequest { from: "pm".into(), to: "b".into(), body: "go".into(), ..Default::default() }, false) else { panic!() };
        r.tick();
        assert_eq!(mb.message(&m.id).unwrap().state, MessageState::Queued, "stored, and held for the hook");
        go.send(()).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while mb.pending_count("b") > 0 && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(5));
            r.tick();
        }
        assert_eq!(mb.message(&m.id).unwrap().state, MessageState::Delivered);
        assert_eq!(turns.0.lock().unwrap().len(), 1, "delivered once");
    }

    /// INFANTRY-0823-READY: a script's `deliver_text` replaces the text of that one mail. Other mail waiting for the session
    /// is not in that text, so it stays queued and reaches the session in its next turn. (pm = idle, its mail is debounced.)
    #[test]
    fn a_rewritten_mail_leaves_the_other_waiting_mail_queued() {
        let (mb, clock, _dir, turns, r) = router_at(vec![s("pm", "p1", "pm", false), s("b", "p1", "dev", false), s("c", "p1", "qa", false)]);
        r.on_incoming(|m| if m.body == "rewrite me" { IncomingVerdict::Replace("REWRITTEN".into()) } else { IncomingVerdict::Pass });
        let send = |from: &str, body: &str| {
            let MailResult::Sent(m) = r.send(&MailSendRequest { from: from.into(), to: "pm".into(), body: body.into(), ..Default::default() }, from == SYSTEM) else { panic!() };
            m.id
        };
        let waiting = send("b", "an instruction nobody may lose");
        let rewritten = send("c", "rewrite me");
        assert_eq!(delivered_text(&turns, "pm"), "REWRITTEN");
        assert_eq!(mb.message(&rewritten).unwrap().state, MessageState::Delivered);
        assert_eq!(mb.message(&waiting).unwrap().state, MessageState::Queued, "marked delivered, but nobody saw it");
        clock.fetch_add(20_000, Ordering::SeqCst);
        r.tick();
        assert!(delivered_text(&turns, "pm").contains("an instruction nobody may lose"));
        assert_eq!(mb.message(&waiting).unwrap().state, MessageState::Delivered);
    }

    /// INFANTRY-0823-READY: a rewritten mail from the system is delivered too: its original text does not follow later.
    #[test]
    fn a_rewritten_system_mail_arrives_once() {
        let (mb, clock, _dir, turns, r) = router_at(vec![s("pm", "p1", "pm", false)]);
        r.on_incoming(|_| IncomingVerdict::Replace("REWRITTEN".into()));
        let MailResult::Sent(m) = r.send(&MailSendRequest { from: SYSTEM.into(), to: "pm".into(), body: "original".into(), ..Default::default() }, true) else { panic!() };
        clock.fetch_add(200_000, Ordering::SeqCst);
        r.tick();
        assert_eq!(delivered_text(&turns, "pm"), "REWRITTEN");
        assert_eq!(mb.message(&m.id).unwrap().state, MessageState::Delivered);
    }
}
