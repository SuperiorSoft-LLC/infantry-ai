// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! The daemon side of each unit's ports: the board's [`BoardEnv`], the work half's [`SessionLauncher`] and
//! [`WorkspaceProvider`], the mail router's directory and turn sink, the questions host, and the session observer that
//! feeds usage, mail wakes and the done protocol.

/// WAKE-2: the one wake decision (`notify.wake.kinds` for the receiver's role, then the shared dedupe gate) every wake source
/// uses: board notices, tool mails and scripts.
pub fn decide_wake(settings: &super::settings::SettingsUnit, gate: &infantry_mail::notify::wake::WakeGate, role: Option<&str>, session_id: &str, kind: &str, key: &str) -> infantry_mail::notify::wake::Wake {
    use infantry_mail::notify::wake::{WakePolicy, WAKE_KINDS_SETTING};
    let d = serde_json::json!({ "role": role });
    let raw = settings.resolve(WAKE_KINDS_SETTING, &d)["value"].as_str().map(str::to_string);
    gate.decide(&WakePolicy::parse(raw.as_deref()), session_id, kind, key)
}

use crate::board::Board as ProfileBoard;
use crate::sessions::{Daemon, NewOpts, SessionObserver};
use infantry_board::env::{BoardAgent, BoardEnv, ProviderFacts};
use infantry_board::Dispatcher;
use infantry_mail::mail::router::{MailRouter, ProjectRef, SessionDirectory, SessionInfo as MailSession, TurnSink};
use infantry_mail::notify::questions::QuestionHost;
use infantry_orchestrator_api::{
    DoneReport, LaunchRequest, LaunchedSession, RoutingRule as OrchRule, SessionLauncher, WorkerState, Workspace, WorkspaceProvider, WorkspaceRelease, WorkspaceRequest,
};
use infantry_projects::ticket_branches::{TicketBranchOutcome, TicketBranchRequest};
use infantry_projects::Projects;
use infantry_protocol::projects::RoutingRule;
use infantry_protocol::session::{SessionRecord, SessionState};
use infantry_protocol::MessageOrigin;
use infantry_usage::meter::{SessionInfo as UsageSession, TurnOrigin};
use infantry_usage::pacing::{meter_for, PacingVerdict};
use infantry_usage::UsageService;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The session's process is gone for good (killed, exited, failed at start).
pub fn ended(r: &SessionRecord) -> bool {
    matches!(r.state, SessionState::Exited | SessionState::Failed)
}

/// The usage pacer's "running workers": a session with a ticket that is live AND working (starting or in a turn).
/// Idle, waiting-for-input, exited sessions and the PM do not hold a worker slot.
pub fn counts_as_worker(r: &SessionRecord) -> bool {
    r.ticket_id.is_some()
        && matches!(r.state, SessionState::Starting | SessionState::Busy)
        && !r.role.as_deref().map(|x| x.trim().eq_ignore_ascii_case("pm")).unwrap_or(false)
}

/// ROUTING-1: a rule list is accepted when every rule names a harness this daemon runs.
pub fn validate_routing(daemon: &Daemon, rules: Vec<RoutingRule>) -> Result<Vec<RoutingRule>, String> {
    let have = daemon.providers();
    for r in &rules {
        let p = r.provider.trim();
        if p.is_empty() || r.model.trim().is_empty() {
            return Err(format!("routing rule `{}` needs a provider and a model", r.name));
        }
        if !have.iter().any(|h| h == p) {
            return Err(format!("routing rule `{}` names provider `{p}`, which this daemon does not run ({})", r.name, have.join(", ")));
        }
    }
    Ok(rules)
}

fn to_orch(r: &RoutingRule) -> Option<OrchRule> {
    serde_json::from_value(serde_json::to_value(r).ok()?).ok()
}

/// Local minute of the day; the daemon has no time-zone database, so this is UTC (quiet hours are off by default).
pub fn minute_of_day() -> u32 {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    ((secs / 60) % (24 * 60)) as u32
}

// ---- the board -----------------------------------------------------------------------------------------------

pub struct DaemonBoardEnv {
    daemon: Arc<Daemon>,
    projects: Arc<Projects>,
    profiles: ProfileBoard,
    usage: Arc<UsageService>,
    /// The notification service, set once it exists (it is built after the board env).
    notify: std::sync::OnceLock<Arc<infantry_mail::notify::push::NotifyService>>,
    /// Scoped settings (`lanes.maxInProgress`).
    settings: super::settings::SettingsUnit,
    /// The script hook store, set once it exists (`autoStart=false` hooks).
    hooks: std::sync::OnceLock<Arc<infantry_scripting::hooks::HookStore>>,
    /// The mail router and the attention list a worker's bad end is told through (PIPE-RESTART-1; set once they exist).
    lead_notice: std::sync::OnceLock<(Arc<infantry_mail::mail::router::MailRouter>, Arc<infantry_mail::notify::attention::AttentionStore>)>,
    /// WAKE-1: remembers which (session, kind, key) already woke.
    wake_gate: Arc<infantry_mail::notify::wake::WakeGate>,
    notice_kinds: Arc<infantry_mail::notify::wake::KindRegistry>,
}

/// `board.restartResumeSeconds`: how long a resumed session must live before a restart counts as working.
pub const BOARD_RESTART_RESUME_SECONDS: &str = "board.restartResumeSeconds";

/// `lanes.maxInProgress`: scopes app, project, role; default = the usage pacing allowance.
pub const LANES_MAX_IN_PROGRESS: &str = "lanes.maxInProgress";

/// SUBTASKS-REQUIRED-1: `tickets.requireSubtasks` (app scope, owner-only, default on): a ticket with no subtasks cannot be started.
pub const TICKETS_REQUIRE_SUBTASKS: &str = "tickets.requireSubtasks";

/// SUBTASKS-REQUIRED-1: the rule is on unless the owner stored `false` (or "false", "off", "no", "0") in `tickets.requireSubtasks`.
pub fn subtasks_required(stored: Option<&serde_json::Value>) -> bool {
    !stored.is_some_and(|v| v.as_bool() == Some(false) || v.as_str().is_some_and(|x| matches!(x.trim().to_lowercase().as_str(), "false" | "off" | "no" | "0")))
}

/// PIPE-ROLE-1: `tickets.defaultRole` (scopes app, project): the role of a ticket that has none.
pub const TICKETS_DEFAULT_ROLE: &str = "tickets.defaultRole";
/// The generic default when the setting is unset: the catalog's role for work with no specialty.
pub const GENERIC_DEFAULT_ROLE: &str = "custom";

/// `board.doneReport` (scopes app, project): the DONE-report block appended to a brief whose ticket has none.
/// Empty or `off` turns it off; `<id>` is the ticket id.
pub const BOARD_DONE_REPORT: &str = "board.doneReport";
/// The setting's default text (data: change it with `settings_set`, not here).
pub const DEFAULT_DONE_REPORT: &str = "DONE REPORT (mandatory): when you finish, mail the lead (`infantry send starter \"<report>\"`; \
moving the ticket alone is not enough). Questions go to the lead by mail too, never as a question in your own console. The report names: \
(1) the merge commit; (2) each check and its PASS/FAIL; (3) the \"test later\" items; (4) whether your worktree was removed (cd out of it \
before removing it; never remove a shared merge checkout); (5) anything visible to the owner.";

impl DaemonBoardEnv {
    pub fn new(daemon: Arc<Daemon>, projects: Arc<Projects>, state_dir: &Path, usage: Arc<UsageService>, db: Arc<infantry_core::db::Db>) -> DaemonBoardEnv {
        DaemonBoardEnv {
            daemon,
            projects,
            profiles: ProfileBoard::new(state_dir),
            usage,
            notify: std::sync::OnceLock::new(),
            settings: super::settings::SettingsUnit { db },
            hooks: std::sync::OnceLock::new(),
            lead_notice: std::sync::OnceLock::new(),
            wake_gate: Arc::new(infantry_mail::notify::wake::WakeGate::new(2000)),
            notice_kinds: {
                let r = Arc::new(infantry_mail::notify::wake::KindRegistry::default());
                super::notify_kinds::declare_builtin(&r);
                r
            },
        }
    }

    /// The one gate every wake source shares (comments, mails, build notices), so one event wakes a session once.
    pub fn wake_gate(&self) -> Arc<infantry_mail::notify::wake::WakeGate> {
        self.wake_gate.clone()
    }

    /// The kinds the senders declared (the Notifications card lists them).
    pub fn notice_kinds(&self) -> Arc<infantry_mail::notify::wake::KindRegistry> {
        self.notice_kinds.clone()
    }

    pub fn set_lead_notice(&self, mail: Arc<infantry_mail::mail::router::MailRouter>, attention: Arc<infantry_mail::notify::attention::AttentionStore>) {
        let _ = self.lead_notice.set((mail, attention));
    }

    pub fn set_hooks(&self, h: Arc<infantry_scripting::hooks::HookStore>) {
        let _ = self.hooks.set(h);
    }

    pub fn set_notify(&self, n: Arc<infantry_mail::notify::push::NotifyService>) {
        let _ = self.notify.set(n);
    }

    fn project(&self, id: Option<&str>) -> Option<infantry_protocol::projects::Project> {
        self.projects.store.get(id?).ok()
    }

    /// The most workers the usage pacing allows now: the largest allowance over the meters (no limit, or no reading,
    /// follows the lane cap). At least 1. The meter's own start check still refuses a start over its allowance.
    fn pacing_allowance(&self, project_id: Option<&str>, role: &str) -> u32 {
        let meters = self.usage.report().meters;
        let lane = BoardEnv::lane_cap(self, project_id, role);
        if meters.is_empty() || meters.iter().any(|m| m.allowance.is_none()) {
            return lane;
        }
        meters.iter().filter_map(|m| m.allowance).max().unwrap_or(1).max(1) as u32
    }
}

/// NEEDS-INPUT-1: `questions.pmRole` (scopes app, project, role): the role whose live session answers a routed question.
pub const QUESTIONS_PM_ROLE: &str = "questions.pmRole";

impl DaemonBoardEnv {
    /// The live session that answers [session]'s routed questions: the project's session of the `questions.pmRole` role
    /// (default `pm`), never [session] itself. None = nobody to route to (the owner answers).
    pub fn question_answerer(&self, session: &str) -> Option<String> {
        let me = self.daemon.record(session)?;
        let d = serde_json::json!({"session": session, "project": me.project_id, "role": me.role});
        let role = self.settings.resolve(QUESTIONS_PM_ROLE, &d).get("value").and_then(|v| v.as_str()).map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).unwrap_or_else(|| "pm".into());
        self.daemon.records().into_iter().find(|r| r.id != session && r.role.as_deref() == Some(role.as_str()) && r.project_id == me.project_id && !ended(r)).map(|r| r.id)
    }

    /// One wake of [session] through the WAKE-1 policy (kind + dedupe key); false = it could not be delivered.
    pub fn wake_session(&self, session: &str, kind: &str, key: &str, subject: &str, line: &str) -> bool {
        BoardEnv::notify_notice(self, session, kind, key, subject, line)
    }
}

impl BoardEnv for DaemonBoardEnv {
    fn default_ticket_project(&self) -> Option<String> {
        sole_project(&self.projects)
    }
    fn session_project(&self, session_id: &str) -> Option<String> {
        self.daemon.record(session_id).and_then(|r| r.project_id).filter(|p| !p.trim().is_empty())
    }
    fn now_ms(&self) -> i64 {
        super::now_ms()
    }
    fn project_known(&self, project_id: &str) -> Option<bool> {
        Some(self.projects.store.get(project_id).is_ok())
    }
    fn project_root(&self, project_id: &str) -> Option<std::path::PathBuf> {
        super::project_dir(&self.projects, project_id)
    }
    fn project_json(&self, project_id: &str) -> Option<String> {
        self.projects.store.get(project_id).ok().and_then(|p| serde_json::to_string(&p).ok())
    }
    fn agents(&self) -> Vec<BoardAgent> {
        self.profiles
            .agents(None)
            .unwrap_or_default()
            .into_iter()
            .map(|a| BoardAgent { id: a.id, name: a.name, role: Some(a.role).filter(|r| !r.is_empty()), provider: a.provider, model: a.model, effort: a.effort })
            .collect()
    }
    fn sessions_on(&self) -> bool {
        true
    }
    fn default_provider(&self) -> Option<String> {
        Some(self.daemon.harness.name().to_string())
    }
    fn provider(&self, id: &str) -> Option<ProviderFacts> {
        self.daemon.harness_for(Some(id)).map(|h| ProviderFacts { id: h.name().to_string(), ..Default::default() })
    }
    fn check_spawn(&self, provider: Option<&str>, _model: Option<&str>) -> Option<String> {
        let p = provider.filter(|p| !p.trim().is_empty())?;
        match self.daemon.harness_for(Some(p)) {
            Some(_) => None,
            None => Some(format!("no harness named `{p}` on this daemon (it runs {})", self.daemon.providers().join(", "))),
        }
    }
    fn branch_name(&self, raw: &str) -> Result<String, String> {
        infantry_projects::store::check_base_branch_name(raw).map_err(|e| e.0)
    }
    fn check_base(&self, project_id: &str, branch: &str) -> Result<(), String> {
        let dir = super::project_dir(&self.projects, project_id).ok_or_else(|| format!("project {project_id} has no folder to check `{branch}` in"))?;
        match self.projects.branches.resolve_base(&dir, branch) {
            Some(_) => Ok(()),
            None => Err(format!("base branch '{branch}' does not resolve to a commit in {}", dir.display())),
        }
    }
    fn is_registry_agent(&self, id: &str) -> bool {
        self.agents().iter().any(|a| a.id.as_deref() == Some(id))
    }
    fn is_session(&self, id: &str) -> bool {
        self.daemon.record(id).is_some()
    }
    fn live_sessions(&self, agent_id: &str, project_id: Option<&str>) -> Vec<String> {
        self.daemon
            .records()
            .into_iter()
            .filter(|r| r.agent_id.as_deref() == Some(agent_id) && !ended(r))
            .filter(|r| project_id.is_none() || r.project_id.as_deref() == project_id)
            .map(|r| r.id)
            .collect()
    }
    fn notify_owner(&self, title: &str, body: &str, ticket_id: &str, project_id: Option<&str>) -> bool {
        let Some(n) = self.notify.get() else { return false };
        let req = infantry_mail::notify::push::NotifyRequest {
            title: title.chars().take(infantry_mail::notify::push::MAX_TITLE).collect(),
            body: body.chars().take(infantry_mail::notify::push::MAX_BODY).collect(),
            ticket_id: Some(ticket_id.to_string()),
            ..Default::default()
        };
        n.notify(&req, project_id).is_ok()
    }
    fn live_role_sessions(&self, role: &str, project_id: Option<&str>) -> Vec<String> {
        self.daemon
            .records()
            .into_iter()
            .filter(|r| r.role.as_deref() == Some(role) && !ended(r))
            .filter(|r| project_id.is_none() || r.project_id.as_deref() == project_id)
            .map(|r| r.id)
            .collect()
    }
    fn is_role(&self, role: &str) -> bool {
        self.agents().iter().any(|a| a.role.as_deref() == Some(role)) || self.daemon.records().iter().any(|r| r.role.as_deref() == Some(role))
    }
    fn is_live_session(&self, id: &str) -> bool {
        self.daemon.record(id).is_some_and(|r| !ended(&r))
    }
    fn notify_session(&self, session_id: &str, subject: &str, line: &str) -> bool {
        self.daemon.deliver(session_id, &format!("{subject}\n{line}")).is_ok()
    }
    fn notify_notice(&self, session_id: &str, kind: &str, key: &str, subject: &str, line: &str) -> bool {
        use infantry_mail::notify::wake::Wake;
        match decide_wake(&self.settings, &self.wake_gate, self.daemon.record(session_id).and_then(|r| r.role).as_deref(), session_id, kind, key) {
            Wake::Now => self.notify_session(session_id, subject, line),
            Wake::Duplicate => true,
            Wake::Inbox => {
                // Not a turn: the line waits in the attention list, read on the next real turn.
                if let Some((_, attention)) = self.lead_notice.get() {
                    let _ = attention.raise(&infantry_mail::notify::attention::AttentionRaise {
                        kind: "notice".into(),
                        session_id: Some(session_id.to_string()),
                        outcome: format!("inbox:{kind}"),
                        detail: format!("{subject}
{line}"),
                        ..Default::default()
                    });
                }
                true
            }
        }
    }
    fn notify_inbox(&self, session_id: &str, subject: &str, line: &str) -> bool {
        if let Some((_, attention)) = self.lead_notice.get() {
            let _ = attention.raise(&infantry_mail::notify::attention::AttentionRaise {
                kind: "notice".into(),
                session_id: Some(session_id.to_string()),
                outcome: "inbox:ticket.notify".into(),
                detail: format!("{subject}
{line}"),
                ..Default::default()
            });
        }
        true
    }
    fn alert_session(&self, session_id: &str, subject: &str, line: &str, ticket_id: &str) -> bool {
        let t0 = std::time::Instant::now();
        let r = self.daemon.deliver_urgent(session_id, &format!("{subject}\n{line}"));
        let (how, ok) = match &r {
            Ok(h) => (h.to_string(), true),
            Err(e) => (format!("refused: {e}"), false),
        };
        crate::health::record_notice(subject, ticket_id, session_id, &how, t0.elapsed().as_millis() as i64, line);
        ok
    }
    fn worker_failed(&self, f: &infantry_board::env::WorkerFailed<'_>) -> bool {
        let Some((mail, attention)) = self.lead_notice.get() else { return false };
        // WAKE-2: the failure comment and this mail are one event: the lead is woken once (same kind + key as the comment).
        let lead = f.lead.filter(|l| {
            let key = format!("{}:{}", f.session_id, f.outcome);
            let role = self.daemon.record(l).and_then(|r| r.role);
            !matches!(decide_wake(&self.settings, &self.wake_gate, role.as_deref(), l, "worker.failed", &key), infantry_mail::notify::wake::Wake::Duplicate | infantry_mail::notify::wake::Wake::Inbox)
        });
        let told = lead.is_none() && f.lead.is_some();
        let down = super::watch::WorkerDown { ticket_id: f.ticket_id, session_id: f.session_id, lead, outcome: f.outcome, subject: f.subject, detail: f.detail };
        super::watch::worker_down(attention, mail, &down) || told
    }
    fn require_subtasks(&self) -> bool {
        subtasks_required(self.settings.app(TICKETS_REQUIRE_SUBTASKS).as_ref())
    }
    fn restart_resume_window_ms(&self) -> u64 {
        let s = self.settings.app(BOARD_RESTART_RESUME_SECONDS);
        let secs = s.and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|x| x.trim().parse().ok())));
        secs.unwrap_or(20) * 1000
    }
    fn branch_facts(&self, project_id: Option<&str>, branch: Option<&str>, base: Option<&str>) -> Option<String> {
        let dir = super::project_dir(&self.projects, project_id?)?;
        let run = |args: &[&str]| infantry_proc::command("git").arg("-C").arg(&dir).args(args).output().ok();
        let out = |args: &[&str]| run(args).filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|t| !t.is_empty());
        let branch = branch?;
        let short = |r: &str| out(&["rev-parse", "--short=9", "--verify", "--quiet", r]);
        let tip = short(branch)?;
        let target = base.map(str::to_string).or_else(|| out(&["rev-parse", "--abbrev-ref", "HEAD"]))?;
        let merged = run(&["merge-base", "--is-ancestor", branch, &target]).is_some_and(|o| o.status.success());
        let target_tip = short(&target).unwrap_or_default();
        Some(if merged {
            format!("branch {branch} @ {tip} merged into {target} @ {target_tip}")
        } else {
            format!("branch {branch} @ {tip} NOT merged into {target} @ {target_tip} yet")
        })
    }
    fn git(&self, project_id: Option<&str>, args: &[&str]) -> Option<Vec<u8>> {
        let dir = super::project_dir(&self.projects, project_id?)?;
        let o = infantry_proc::command("git").arg("-C").arg(&dir).args(args).output().ok()?;
        o.status.success().then_some(o.stdout)
    }
    fn lane_cap(&self, project_id: Option<&str>, role: &str) -> u32 {
        project_id.map(|p| self.projects.store.lane_cap_of(p, role)).unwrap_or(1).max(1) as u32
    }
    fn max_in_progress(&self, project_id: Option<&str>, role: &str) -> u32 {
        let d = serde_json::json!({ "project": project_id, "role": role });
        let v = self.settings.resolve(LANES_MAX_IN_PROGRESS, &d)["value"].clone();
        // An explicit setting wins; unset, the cap is the usage pacing allowance (`infantry usage`), so workers of a role
        // wait on the owner's pacing and on nothing else.
        v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|n| *n >= 1).map(|n| n as u32).unwrap_or_else(|| self.pacing_allowance(project_id, role))
    }
    fn default_role(&self, project_id: Option<&str>) -> Option<String> {
        let d = serde_json::json!({ "project": project_id });
        let v = self.settings.resolve(TICKETS_DEFAULT_ROLE, &d)["value"].clone();
        let set = v.as_str().map(str::trim).filter(|s| !s.is_empty() && !s.contains(char::is_whitespace));
        Some(set.unwrap_or(GENERIC_DEFAULT_ROLE).to_string())
    }
    fn done_report_block(&self, project_id: Option<&str>) -> Option<String> {
        let d = serde_json::json!({ "project": project_id });
        match self.settings.resolve(BOARD_DONE_REPORT, &d)["value"].as_str() {
            // An explicit value wins ("off" or empty turns the block off); unset, the default text.
            Some(s) if s.trim().is_empty() || s.trim().eq_ignore_ascii_case("off") => None,
            Some(s) => Some(s.to_string()),
            None => Some(DEFAULT_DONE_REPORT.to_string()),
        }
    }
    fn auto_start_next(&self, project_id: Option<&str>) -> bool {
        let off = |v: Option<&serde_json::Value>| match v {
            Some(serde_json::Value::Bool(b)) => !*b,
            Some(serde_json::Value::String(s)) => matches!(s.trim().to_lowercase().as_str(), "false" | "off" | "0" | "no"),
            _ => false,
        };
        let Some(h) = self.hooks.get() else { return true };
        !h.list(project_id.unwrap_or("")).iter().any(|hook| hook.enabled && off(hook.args.get("autoStart")))
    }
    fn routing_rules(&self, project_id: Option<&str>) -> Vec<OrchRule> {
        self.project(project_id).map(|p| p.routing_rules.iter().filter_map(to_orch).collect()).unwrap_or_default()
    }
    fn pacing_refusal(&self, provider: Option<&str>, model: Option<&str>) -> Option<String> {
        let p = provider.map(str::to_string).unwrap_or_else(|| self.daemon.harness.name().to_string());
        match self.usage.check(&meter_for(&p, model)) {
            PacingVerdict::Over { reason } => Some(reason),
            PacingVerdict::Allow { .. } => None,
        }
    }
    fn session_label(&self, session_id: &str) -> Option<String> {
        let r = self.daemon.record(session_id)?;
        let name = r.agent_id.as_deref().and_then(|a| self.agent(a)).map(|a| a.name);
        Some(name.or(r.role.clone()).unwrap_or_else(|| session_id.to_string()))
    }
    fn image_path(&self, project_id: Option<&str>, rel: &str) -> Option<String> {
        match project_id.and_then(|p| super::project_dir(&self.projects, p)) {
            Some(d) => Some(d.join(rel).to_string_lossy().into_owned()),
            None => Some(rel.to_string()),
        }
    }
    fn normalize_images(&self, _project_id: Option<&str>, images: &[String]) -> Result<Vec<String>, String> {
        Ok(images.iter().map(|i| i.trim().to_string()).filter(|i| !i.is_empty()).collect())
    }
}

// ---- the work half -------------------------------------------------------------------------------------------

/// Ticket worktrees through infantry-projects' ticket branches.
pub struct DaemonWorkspaces {
    pub projects: Arc<Projects>,
    /// Where ticket starts cut when the project's own folder is not a repository.
    pub repo: Option<PathBuf>,
    /// RR-7: the daemon whose runners plugin makes the workspace of a ticket pinned to a remote runner, ON that runner.
    pub daemon: Arc<Daemon>,
}

impl DaemonWorkspaces {
    fn repo_of(&self, project_id: Option<&str>) -> Option<PathBuf> {
        if let Some(d) = project_id.and_then(|p| super::project_dir(&self.projects, p)) {
            if self.projects.branches.common_dir(&d).is_some() {
                return Some(d);
            }
        }
        self.repo.clone().filter(|r| self.projects.branches.common_dir(r).is_some())
    }
}

impl WorkspaceProvider for DaemonWorkspaces {
    fn wants_worktree(&self, project_id: Option<&str>) -> bool {
        self.repo_of(project_id).is_some()
    }
    fn ensure(&self, req: &WorkspaceRequest) -> Result<Workspace, String> {
        let repo = self.repo_of(req.project_id.as_deref()).ok_or("no repository to cut a ticket branch in")?;
        let base = req
            .base_branch
            .clone()
            .filter(|b| !b.trim().is_empty())
            .or_else(|| req.project_id.as_deref().and_then(|p| self.projects.store.base_branch_of(p)))
            .unwrap_or_else(|| "HEAD".into());
        if infantry_runner_source::remote::is_remote(req.runner.as_deref()) {
            let ws = self.daemon.remote_workspace().ok_or("a remote runner needs the runners plugin (no remote workspace is registered)")?;
            let spec = infantry_runner_source::remote::TicketSpec {
                ticket_id: req.ticket_id.clone(),
                title: req.title.clone(),
                project_id: req.project_id.clone(),
                base_branch: Some(base.clone()).filter(|b| b != "HEAD"),
                recorded_branch: req.recorded_branch.clone(),
                recorded_base: req.recorded_base.clone(),
            };
            let w = ws.ensure(req.runner.as_deref().unwrap_or(""), &spec)?;
            return Ok(Workspace { branch: w.branch, base: w.base, path: w.path, note: w.note });
        }
        let out = self.projects.branches.ensure(&TicketBranchRequest {
            ticket_id: req.ticket_id.clone(),
            title: req.title.clone(),
            repo,
            base_branch: base,
            recorded_branch: req.recorded_branch.clone(),
            recorded_base: req.recorded_base.clone(),
        });
        match out {
            TicketBranchOutcome::Ready { worktree, note, warning } => Ok(Workspace {
                branch: worktree.branch,
                base: worktree.base,
                path: worktree.path,
                note: match (note, warning) {
                    (Some(n), Some(w)) => Some(format!("{n}; {w}")),
                    (n, w) => n.or(w),
                },
            }),
            TicketBranchOutcome::Refused(why) => Err(why),
        }
    }
    fn folder(&self, project_id: Option<&str>) -> Result<Option<String>, String> {
        Ok(project_id.and_then(|p| super::project_dir(&self.projects, p)).map(|d| d.to_string_lossy().into_owned()))
    }
    fn release(&self, req: &WorkspaceRelease) -> Result<Option<String>, String> {
        match self.repo_of(req.project_id.as_deref()) {
            Some(repo) => {
                // A test daemon the worker left running from this worktree stops with it: by pid, from its record. TEST-ISOLATE-1:
                // stopped BEFORE the removal (found by a dry run), since a process whose cwd or files are in the folder makes
                // `git worktree remove` fail with "Permission denied" on Windows; after a failed removal it was never stopped.
                if !req.dry_run {
                    if let Ok(Some(path)) = super::worktree_sweep::release_ticket_worktree(&self.projects, &repo, &WorkspaceRelease { dry_run: true, ..req.clone() }) {
                        let owners = crate::health::owner_ports(crate::auth::env);
                        crate::health::stop_daemons_under(&crate::health::daemon_registry_dir(), std::path::Path::new(&path), std::process::id(), &owners);
                    }
                }
                super::worktree_sweep::release_ticket_worktree(&self.projects, &repo, req)
            }
            None => Ok(None),
        }
    }
}

/// Ticket workers through the daemon's session manager.
pub struct DaemonLauncher {
    pub daemon: Arc<Daemon>,
    pub handle: tokio::runtime::Handle,
    /// The worktree registry a ticket worker's checkout is registered in (the hello `worktrees` frame lists it).
    pub worktrees: Arc<infantry_projects::worktree::WorktreeManager>,
    pub projects: Arc<Projects>,
    pub repo: Option<PathBuf>,
}

/// A session's worktree as the registry knows it (Kotlin `SessionRecord.toWorktreeRef`); None without all four parts.
pub fn worktree_ref(r: &SessionRecord) -> Option<infantry_projects::wire::WorktreeRef> {
    let some = |v: &Option<String>| v.clone().filter(|s| !s.trim().is_empty());
    Some(infantry_projects::wire::WorktreeRef {
        session_id: r.id.clone(),
        repo_root: some(&r.repo_root)?,
        path: some(&r.worktree_path)?,
        branch: some(&r.worktree_branch)?,
        base_ref: r.worktree_base_ref.clone()?,
    })
}

impl DaemonLauncher {
    /// The project's clone on a remote runner (a session with no ticket branch runs there); None when the project has no
    /// repository here to clone from (the session then runs in the runner's scratch folder).
    fn clone_folder(&self, runner: &str, project: Option<&str>) -> Result<Option<String>, String> {
        match self.daemon.remote_workspace() {
            Some(ws) => ws.clone_folder(runner, project),
            None => Ok(None),
        }
    }
}

impl SessionLauncher for DaemonLauncher {
    fn launch(&self, r: &LaunchRequest) -> Result<LaunchedSession, String> {
        let _rt = self.handle.enter();
        let cwd = r.workspace.as_ref().map(|w| w.path.clone()).or_else(|| r.folder.clone());
        let opts = NewOpts {
            cwd,
            model: r.model.clone(),
            effort: r.effort.clone(),
            role: r.role.clone(),
            name: None,
            prompt: Some(r.brief.clone()),
            provider: r.provider.clone(),
            ticket_id: Some(r.ticket_id.clone()),
            project_id: r.project_id.clone(),
            open_project: None,
            agent_id: r.agent_id.clone().filter(|a| !a.starts_with("role:")),
            context_limit: r.context_limit,
            runner: Some(r.runner.clone()),
            unattended: r.origin.unattended(),
            spawner: None,
            worktree: r.workspace.as_ref().map(|w| (w.branch.clone(), w.base.clone(), r.folder.clone().unwrap_or_default())),
            runner_cwd: None,
            mode: None,
        };
        let mut opts = opts;
        let remote = infantry_runner_source::remote::is_remote(Some(&r.runner));
        if remote {
            // RR-7: the folder is ON the runner: the ticket's worktree there, or (no ticket branch) the project's clone.
            // This machine's folder means nothing on another host and never reaches the runner.
            opts.cwd = None;
            opts.runner_cwd = match &r.workspace {
                Some(w) => Some(w.path.clone()),
                None => self.clone_folder(&r.runner, r.project_id.as_deref())?,
            };
        }
        let id = self.daemon.launch(opts)?;
        if !remote {
            if let Some(w) = self.daemon.record(&id).as_ref().and_then(worktree_ref) {
                self.worktrees.reconcile(&[w]);
            }
        }
        Ok(LaunchedSession { session_id: id, note: None, workspace: r.workspace.clone() })
    }
    fn stop(&self, session_id: &str, reason: &str) {
        let _rt = self.handle.enter();
        let _ = self.daemon.stop_session(session_id, reason);
    }
    fn remove(&self, session_id: &str, reason: &str) -> bool {
        let _rt = self.handle.enter();
        let _ = self.daemon.stop_session(session_id, reason);
        match self.daemon.delete_session(session_id) {
            Ok(()) => true,
            // Already gone is the goal.
            Err(_) => self.daemon.record(session_id).is_none(),
        }
    }
    fn state(&self, session_id: &str) -> WorkerState {
        match self.daemon.record(session_id) {
            None => WorkerState::Ended,
            Some(r) if ended(&r) => WorkerState::Ended,
            // PIPE-RESTART-1: a process that died at rest (killed, crashed: a non-zero exit) is a dead worker even though the
            // session reads IDLE; a normal rest between turns has no exit code or 0.
            Some(r) if r.state == SessionState::Idle && !r.is_process_alive && r.last_exit_code.is_some_and(|c| c != 0) => WorkerState::Ended,
            Some(_) if self.daemon.turn_active(session_id) == Some(true) => WorkerState::Busy,
            Some(_) => WorkerState::Idle,
        }
    }
    fn prompt(&self, session_id: &str, text: &str) -> bool {
        let _rt = self.handle.enter();
        self.daemon.deliver(session_id, text).is_ok()
    }
}

// ---- mail ----------------------------------------------------------------------------------------------------

pub struct Directory {
    pub daemon: Arc<Daemon>,
    pub projects: Arc<Projects>,
    /// Who started a ticket (the board's `started_by`): the starter of a worker the board launched.
    pub ticket_starter: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
}

/// The session that spawned `session`, else the session that started its ticket (a board start: MCP / CLI ticket_start,
/// a lane move, start-next). `owner` and blanks are no starter. Mail `starter` and chat both resolve through this.
pub fn starter_of(daemon: &Daemon, ticket_starter: &dyn Fn(&str) -> Option<String>, session: &str) -> Option<String> {
    let rec = daemon.record(session)?;
    let blank = |x: Option<String>| x.filter(|v| !v.trim().is_empty() && v != "owner");
    blank(rec.spawner_session_id).or_else(|| blank(ticket_starter(rec.ticket_id.as_deref()?)))
}

impl SessionDirectory for Directory {
    fn sessions(&self) -> Vec<MailSession> {
        self.daemon
            .records()
            .into_iter()
            .map(|r| MailSession {
                busy: r.is_busy(),
                live: r.live(),
                resumable: !ended(&r) || r.resumable(),
                last_active: r.last_event_at.unwrap_or(r.last_heartbeat),
                id: r.id,
                project_id: r.project_id,
                role: r.role,
                agent_id: r.agent_id,
            })
            .collect()
    }
    fn projects(&self) -> Vec<ProjectRef> {
        self.projects.store.list().into_iter().map(|p| ProjectRef { key: p.name.clone(), id: p.id }).collect()
    }
    fn starter_of(&self, session: &str) -> Option<String> {
        starter_of(&self.daemon, self.ticket_starter.as_ref(), session)
    }
}

pub struct Turns {
    pub daemon: Arc<Daemon>,
    pub handle: tokio::runtime::Handle,
}

impl TurnSink for Turns {
    fn inject(&self, session: &str, text: &str, _origin: &MessageOrigin) -> Result<(), String> {
        let _rt = self.handle.enter();
        self.daemon.deliver(session, text)
    }
}

pub struct Questions {
    pub daemon: Arc<Daemon>,
    pub handle: tokio::runtime::Handle,
}

impl QuestionHost for Questions {
    fn notify(&self, session: &str, subject: &str, body: &str, _thread: &str) -> bool {
        let _rt = self.handle.enter();
        self.daemon.deliver(session, &format!("{subject}\n\n{body}")).is_ok()
    }
    fn session_exists(&self, session: &str) -> bool {
        self.daemon.record(session).is_some()
    }
    fn session_busy(&self, session: &str) -> bool {
        self.daemon.turn_active(session) == Some(true)
    }
}

// ---- session life ----------------------------------------------------------------------------------------------

/// Feeds usage at once; the done protocol and mail wakes run later on the blocking pool (the observer is called
/// with the session's lock held, and both call back into the session manager).
pub struct WorkObserver {
    pub dispatcher: Arc<Dispatcher>,
    pub usage: Arc<UsageService>,
    pub mail: Arc<MailRouter>,
    pub handle: tokio::runtime::Handle,
}

impl WorkObserver {
    /// A ticket worker's turn started or ended, or its process went: push a fresh `usage_report` so every client's
    /// running count matches the start gate (it was only pushed on the limits refresh). Off the observer's call, which
    /// may hold the session entry, and after the state change it reports.
    fn push_usage(&self, rec: &SessionRecord) {
        if rec.ticket_id.is_none() {
            return;
        }
        let usage = self.usage.clone();
        self.handle.spawn_blocking(move || usage.publish_report());
    }
}

fn usage_info(r: &SessionRecord) -> UsageSession {
    UsageSession { id: r.id.clone(), run_count: r.run_count as i64, ticket_id: r.ticket_id.clone(), role: r.role.clone(), provider: r.provider.clone(), model: r.model.clone() }
}

/// Session life as named bus events, for plugins (a generic seam): `session.run_ended` `{sessionId, outcome, detail,
/// role, projectId, ticketId}` when a turn ends (`outcome` = SUCCEEDED, FAILED, KILLED_*), `session.exited`
/// `{sessionId}` when its process is gone.
///
/// PARITY-AUDIT-1 #2 (Kotlin's `DaemonEventPublisher`), from each record push: `session.started` on the first state seen,
/// `session.idle` on a change into IDLE, `session.turn_started` / `session.turn_ended` on the BUSY edges (payload
/// `{sessionId, state, previous, role, projectId, ticketId, agentId}`), `session.mcp` when the MCP link changes
/// (`{sessionId, state, previous, at, role, projectId}`), `session.ended` `{sessionId}` on exit and `session.woken`
/// `{sessionId, reason, ref, projectId}` when a turn starts.
pub struct RunEvents {
    pub bus: infantry_core::bus::EventBus,
    seen: std::sync::Mutex<std::collections::HashMap<String, (String, String)>>,
}

impl RunEvents {
    pub fn new(bus: infantry_core::bus::EventBus) -> RunEvents {
        RunEvents { bus, seen: Default::default() }
    }
}

pub const SESSION_STARTED: &str = "session.started";
pub const SESSION_IDLE: &str = "session.idle";
pub const SESSION_TURN_STARTED: &str = "session.turn_started";
pub const SESSION_TURN_ENDED: &str = "session.turn_ended";
pub const SESSION_MCP: &str = "session.mcp";
pub const SESSION_ENDED: &str = "session.ended";
pub const SESSION_WOKEN: &str = "session.woken";
pub const DAEMON_STARTED: &str = "daemon.started";
pub const MAIL_SENT: &str = "mail.sent";
pub const PROGRESS_FAILED: &str = "progress.failed";
/// The `session.mcp` state of a session with no link (no live process).
const NO_MCP: &str = "none";

/// The `mail.sent` payload: `{id, from, to, subject, threadId}`.
pub fn mail_sent_payload(m: &infantry_mail::mail::message::Message) -> serde_json::Value {
    serde_json::json!({"id": m.id, "from": m.from, "to": m.to, "subject": m.subject, "threadId": m.thread_id})
}

/// Pods start their node sessions through the session manager's own `new` frame (unattended).
pub struct PodSessions {
    pub daemon: Arc<crate::sessions::Daemon>,
    pub bus: infantry_core::bus::EventBus,
}

impl crate::pods::PodSessions for PodSessions {
    fn start(&self, l: &crate::pods::Launch) -> Result<crate::pods::Started, String> {
        let body = serde_json::json!({
            "prompt": l.prompt, "unattended": true, "projectId": l.project_id, "cwd": l.working_dir,
            "agentId": l.agent_id, "provider": l.provider, "model": l.model,
        });
        let mut env = infantry_protocol::Envelope::new(crate::wire::NEW, body.to_string());
        env.request_id = Some(format!("pod-{}", uuid::Uuid::new_v4()));
        let mut conn = crate::sessions::Conn::default();
        let out = self.daemon.handle(env, &mut conn);
        if let Some(err) = out.iter().filter_map(|t| serde_json::from_str::<infantry_protocol::Envelope>(t).ok()).find(|e| e.r#type == crate::wire::ERROR) {
            return Err(err.data);
        }
        let id = conn.active.ok_or("the daemon started no session")?;
        let rec = self.daemon.record(&id).ok_or("the session is gone")?;
        Ok(crate::pods::Started { session_id: id, provider: rec.provider, working_dir: rec.working_dir })
    }
    fn kill(&self, session_id: &str, force: bool) {
        let data = if force { format!("{session_id} force") } else { session_id.to_string() };
        let mut conn = crate::sessions::Conn::default();
        let _ = self.daemon.handle(infantry_protocol::Envelope::new(crate::wire::KILL, data), &mut conn);
    }
    fn push(&self, status: &serde_json::Value) {
        self.bus.publish(infantry_protocol::Envelope::new(crate::pods::frames::POD, status.to_string()));
    }
}

/// A session's process is gone: its open requests to the owner are superseded (nobody is left to read an answer).
pub struct RequestOrphans {
    pub requests: Arc<infantry_mail::notify::requests::OsRequests>,
}
impl SessionObserver for RequestOrphans {
    fn on_exit(&self, rec: &SessionRecord) {
        self.requests.orphan_session(&rec.id);
    }
}

pub const SESSION_RUN_ENDED: &str = "session.run_ended";
pub const SESSION_EXITED: &str = "session.exited";

impl SessionObserver for RunEvents {
    fn on_turn_end(&self, rec: &SessionRecord, outcome: &str, detail: &str) {
        self.bus.emit(
            SESSION_RUN_ENDED,
            serde_json::json!({"sessionId": rec.id, "outcome": outcome, "detail": detail, "role": rec.role, "projectId": rec.project_id, "ticketId": rec.ticket_id}),
        );
    }
    fn on_exit(&self, rec: &SessionRecord) {
        self.bus.emit(SESSION_EXITED, serde_json::json!({"sessionId": rec.id}));
        if self.seen.lock().unwrap_or_else(|e| e.into_inner()).remove(&rec.id).is_some() {
            self.bus.emit(SESSION_ENDED, serde_json::json!({"sessionId": rec.id}));
        }
    }
    fn on_turn(&self, rec: &SessionRecord, text: &str) {
        let reason = crate::compose::timeline::wake_reason(rec, text);
        self.bus.emit(SESSION_WOKEN, serde_json::json!({"sessionId": rec.id, "reason": reason, "ref": null, "projectId": rec.project_id}));
    }
    fn on_record(&self, rec: &SessionRecord) {
        let state = serde_json::to_value(rec.state).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        let mcp = rec.mcp.clone().filter(|m| !m.is_empty()).unwrap_or_else(|| NO_MCP.to_string());
        let terminal = matches!(rec.state, infantry_protocol::session::SessionState::Exited | infantry_protocol::session::SessionState::Failed | infantry_protocol::session::SessionState::Orphaned);
        let prev = {
            let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            let prev = seen.get(&rec.id).cloned();
            // A late push of an ended session never starts it again.
            if prev.is_none() && terminal {
                return;
            }
            seen.insert(rec.id.clone(), (state.clone(), mcp.clone()));
            prev
        };
        let (prev_state, prev_mcp) = (prev.as_ref().map(|p| p.0.as_str()), prev.as_ref().map(|p| p.1.as_str()));
        let p = serde_json::json!({"sessionId": rec.id, "state": state, "role": rec.role, "projectId": rec.project_id, "ticketId": rec.ticket_id, "agentId": rec.agent_id, "previous": prev_state});
        if prev.is_none() {
            self.bus.emit(SESSION_STARTED, p.clone());
        }
        if state == "IDLE" && prev_state != Some("IDLE") {
            self.bus.emit(SESSION_IDLE, p.clone());
        }
        if state == "BUSY" && prev_state != Some("BUSY") {
            self.bus.emit(SESSION_TURN_STARTED, p.clone());
        }
        if prev_state == Some("BUSY") && state != "BUSY" {
            self.bus.emit(SESSION_TURN_ENDED, p);
        }
        if prev_mcp != Some(mcp.as_str()) && !(prev_mcp.is_none() && mcp == NO_MCP) {
            self.bus.emit(SESSION_MCP, serde_json::json!({"sessionId": rec.id, "state": mcp, "previous": prev_mcp.filter(|m| *m != NO_MCP), "at": rec.last_event_at, "role": rec.role, "projectId": rec.project_id}));
        }
    }
}

impl SessionObserver for WorkObserver {
    fn on_turn(&self, rec: &SessionRecord, _text: &str) {
        let origin = if rec.ticket_id.is_some() || rec.spawner_session_id.is_some() { TurnOrigin::Agent } else { TurnOrigin::Owner };
        self.usage.on_turn(&usage_info(rec), &origin);
        self.push_usage(rec);
    }
    fn on_stdout(&self, rec: &SessionRecord, line: &str) {
        self.usage.on_stdout(&usage_info(rec), line);
    }
    fn on_exit(&self, rec: &SessionRecord) {
        self.usage.on_exit(&usage_info(rec));
        self.push_usage(rec);
    }
    fn on_rest_exit(&self, rec: &SessionRecord, code: Option<i32>) {
        let Some(ticket) = rec.ticket_id.clone() else { return };
        let detail = format!("the worker's process died while it was idle (exit code {})", code.map(|c| c.to_string()).unwrap_or_else(|| "none".into()));
        let report = DoneReport { ticket_id: ticket, session_id: rec.id.clone(), outcome: "FAILED".into(), detail: Some(detail), background_running: 0 };
        let d = self.dispatcher.clone();
        self.handle.spawn_blocking(move || {
            if let Err(e) = d.on_worker_died(&report) {
                infantry_core::ilog!(warn, "[infantry] dead-worker notice for {} failed: {e:?}", report.ticket_id);
            }
        });
    }
    fn on_turn_end(&self, rec: &SessionRecord, outcome: &str, detail: &str) {
        self.push_usage(rec);
        let (id, ticket) = (rec.id.clone(), rec.ticket_id.clone());
        let (d, m) = (self.dispatcher.clone(), self.mail.clone());
        let report = ticket.map(|t| DoneReport { ticket_id: t, session_id: id.clone(), outcome: outcome.to_string(), detail: Some(detail.to_string()).filter(|s| !s.is_empty()), background_running: rec.background_tasks.len() as u32 });
        self.handle.spawn_blocking(move || {
            if let Some(r) = report {
                if let Err(e) = d.on_done(&r) {
                    infantry_core::ilog!(warn, "[infantry] done protocol for {} failed: {e:?}", r.ticket_id);
                }
            }
            m.session_idle(&id);
        });
    }
}

// ---- knowledge -----------------------------------------------------------------------------------------------

/// What the roles and library units ask of the daemon: the providers it runs and the roles live sessions hold.
pub struct KnowledgePorts {
    pub daemon: Arc<Daemon>,
}

impl infantry_knowledge::DaemonPorts for KnowledgePorts {
    fn provider_ids(&self) -> std::collections::HashSet<String> {
        self.daemon.providers().into_iter().collect()
    }
    fn live_role_ids(&self) -> std::collections::HashSet<String> {
        self.daemon.records().into_iter().filter(|r| !ended(r)).filter_map(|r| r.role).map(|r| r.trim().to_ascii_lowercase()).collect()
    }
}

#[cfg(test)]
mod worker_count_tests {
    use super::*;

    fn rec(state: &str, ticket: Option<&str>, role: Option<&str>) -> SessionRecord {
        let mut v = serde_json::json!({ "id": "s1", "provider": "claude", "workingDir": ".", "spawnedAt": 0, "lastHeartbeat": 0, "state": state });
        if let Some(t) = ticket {
            v["ticketId"] = t.into();
        }
        if let Some(r) = role {
            v["role"] = r.into();
        }
        serde_json::from_value(v).expect("record")
    }

    #[test]
    fn only_a_working_ticket_session_counts() {
        assert!(counts_as_worker(&rec("BUSY", Some("t1"), Some("backend"))));
        assert!(counts_as_worker(&rec("STARTING", Some("t1"), None)));
        assert!(!counts_as_worker(&rec("IDLE", Some("t1"), Some("backend"))), "idle");
        assert!(!counts_as_worker(&rec("WAITING_INPUT", Some("t1"), None)), "waiting");
        assert!(!counts_as_worker(&rec("EXITED", Some("t1"), None)), "exited");
        assert!(!counts_as_worker(&rec("BUSY", None, Some("backend"))), "no ticket");
        assert!(!counts_as_worker(&rec("BUSY", Some("t1"), Some("PM"))), "the pm");
    }
}

#[cfg(test)]
mod session_event_tests {
    use super::*;

    fn rec(state: &str) -> SessionRecord {
        serde_json::from_value(serde_json::json!({ "id": "s1", "provider": "claude", "workingDir": ".", "spawnedAt": 0, "lastHeartbeat": 0, "state": state, "ticketId": "t1", "agentId": "a1", "role": "backend" })).expect("record")
    }

    fn drain(rx: &mut tokio::sync::broadcast::Receiver<infantry_core::bus::NamedEvent>) -> Vec<(String, serde_json::Value)> {
        let mut out = vec![];
        while let Ok(e) = rx.try_recv() {
            out.push((e.name, e.payload));
        }
        out
    }

    fn names(v: &[(String, serde_json::Value)]) -> Vec<&str> {
        v.iter().map(|(n, _)| n.as_str()).collect()
    }

    #[test]
    fn each_session_event_is_published_once_on_its_transition() {
        let bus = infantry_core::bus::EventBus::new(64);
        let mut rx = bus.subscribe_events();
        let ev = RunEvents::new(bus.clone());
        ev.on_record(&rec("STARTING"));
        assert_eq!(names(&drain(&mut rx)), vec![SESSION_STARTED]);
        ev.on_record(&rec("STARTING"));
        assert!(drain(&mut rx).is_empty(), "no change, no event");
        ev.on_record(&rec("BUSY"));
        ev.on_record(&rec("BUSY"));
        let got = drain(&mut rx);
        assert_eq!(names(&got), vec![SESSION_TURN_STARTED]);
        assert_eq!(got[0].1["previous"], "STARTING");
        assert_eq!(got[0].1["ticketId"], "t1");
        assert_eq!(got[0].1["agentId"], "a1");
        ev.on_record(&rec("IDLE"));
        ev.on_record(&rec("IDLE"));
        assert_eq!(names(&drain(&mut rx)), vec![SESSION_IDLE, SESSION_TURN_ENDED]);
        ev.on_turn(&rec("BUSY"), "hello");
        let got = drain(&mut rx);
        assert_eq!(names(&got), vec![SESSION_WOKEN]);
        assert!(got[0].1["reason"].is_string());
        ev.on_exit(&rec("EXITED"));
        assert_eq!(names(&drain(&mut rx)), vec![SESSION_EXITED, SESSION_ENDED]);
        // A late push of the ended session starts nothing.
        ev.on_record(&rec("EXITED"));
        assert!(drain(&mut rx).is_empty());
    }

    #[test]
    fn run_ended_is_kept() {
        let bus = infantry_core::bus::EventBus::new(16);
        let mut rx = bus.subscribe_events();
        RunEvents::new(bus.clone()).on_turn_end(&rec("IDLE"), "SUCCEEDED", "");
        assert_eq!(names(&drain(&mut rx)), vec![SESSION_RUN_ENDED]);
    }

    #[test]
    fn mcp_changes_are_published() {
        let bus = infantry_core::bus::EventBus::new(16);
        let mut rx = bus.subscribe_events();
        let ev = RunEvents::new(bus.clone());
        ev.on_record(&rec("IDLE"));
        drain(&mut rx);
        let mut r = rec("IDLE");
        r.mcp = Some("connected".into());
        ev.on_record(&r);
        ev.on_record(&r);
        let got = drain(&mut rx);
        assert_eq!(names(&got), vec![SESSION_MCP]);
        assert_eq!(got[0].1["state"], "connected");
        assert!(got[0].1["previous"].is_null());
    }
}

#[cfg(test)]
mod starter_tests {
    use super::*;
    use infantry_mail::mail::router::SessionDirectory as _;

    /// SEND-STARTER-1: a board-started worker has no spawner session (the launcher passes none); `send starter`
    /// resolves to the session that started its ticket, as chat does. A spawned session keeps its spawner; `owner` is none.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_board_started_worker_resolves_its_starter_from_the_ticket() {
        use crate::sessions::{Config, NewOpts};
        let dir = std::env::temp_dir().join(format!("infantry-starter-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let daemon = Daemon::new(Arc::new(crate::harness::stub::Stub { start_ms: 5_000, line_ms: 25 }), Config::new(dir.clone(), dir.clone())).unwrap();
        let c = crate::compose::build(&daemon, &dir).unwrap();
        let lead = daemon.launch(NewOpts::default()).unwrap();
        let board_worker = daemon.launch(NewOpts { prompt: Some("go".into()), ticket_id: Some("t1".into()), ..Default::default() }).unwrap();
        let owner_worker = daemon.launch(NewOpts { prompt: Some("go".into()), ticket_id: Some("t2".into()), ..Default::default() }).unwrap();
        let spawned = daemon.launch(NewOpts { prompt: Some("go".into()), spawner: Some(lead.clone()), ticket_id: Some("t1".into()), ..Default::default() }).unwrap();
        let l = lead.clone();
        let d = Directory {
            daemon: daemon.clone(),
            projects: c.projects.clone(),
            ticket_starter: Arc::new(move |t: &str| match t {
                "t1" => Some(l.clone()),
                "t2" => Some("owner".into()),
                _ => None,
            }),
        };
        assert_eq!(d.starter_of(&board_worker).as_deref(), Some(lead.as_str()));
        assert_eq!(d.starter_of(&spawned).as_deref(), Some(lead.as_str()));
        assert_eq!(d.starter_of(&owner_worker), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// SESSION-PROJECT-1: the project rule's lookups over the board and the projects store.
pub struct ProjectRuleLookup {
    pub board: Arc<infantry_board::Board>,
    pub projects: Arc<Projects>,
}

impl crate::project_rule::ProjectLookup for ProjectRuleLookup {
    fn ticket_project(&self, ticket_id: &str) -> Option<String> {
        self.board.find(ticket_id).ok()?.project_id.filter(|p| !p.trim().is_empty())
    }
    fn project_dirs(&self) -> Vec<(String, String)> {
        self.projects.store.list().into_iter().filter(|p| !p.directory.trim().is_empty()).map(|p| (p.id, p.directory)).collect()
    }
}

/// SESSION-PROJECT-2: the one registered project, when there is exactly one (the only unambiguous default for a ticket).
pub fn sole_project(projects: &Projects) -> Option<String> {
    let mut all = projects.store.list();
    if all.len() == 1 { all.pop().map(|p| p.id) } else { None }
}

/// SESSION-PROJECT-2 migration: tickets without a project get the sole project, once. Returns how many.
pub fn assign_missing_ticket_projects(board: &infantry_board::Board, projects: &Projects) -> usize {
    let Some(pid) = sole_project(projects) else { return 0 };
    let Ok(all) = board.list(None, None) else { return 0 };
    let mut n = 0;
    for t in all.into_iter().filter(|t| t.project_id.as_deref().is_none_or(|p| p.trim().is_empty())) {
        let req = infantry_orchestrator_api::TicketSave { id: Some(t.id), project_id: Some(pid.clone()), ..Default::default() };
        if board.save(req, &|_| {}).is_ok() {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod subtasks_required_tests {
    use super::subtasks_required;
    use serde_json::json;

    #[test]
    fn on_by_default_and_off_only_when_the_owner_says_so() {
        assert!(subtasks_required(None), "unset = on");
        assert!(subtasks_required(Some(&json!(true))));
        assert!(subtasks_required(Some(&json!("true"))));
        assert!(subtasks_required(Some(&json!("garbage"))), "an unreadable value keeps the rule on");
        assert!(!subtasks_required(Some(&json!(false))));
        assert!(!subtasks_required(Some(&json!(" OFF "))));
        assert!(!subtasks_required(Some(&json!("false"))));
    }

    #[test]
    fn only_the_owner_can_write_the_setting() {
        assert!(super::super::settings::is_owner_only_setting("tickets.requireSubtasks"));
        assert!(super::super::settings::is_owner_only_setting("Tickets.RequireSubtasks"));
    }
}
