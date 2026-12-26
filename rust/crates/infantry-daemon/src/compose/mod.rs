// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! The composition root (RUST-WIRE-1): every unit built for the port, registered in one infantry-core [`Registry`]
//! with its real dependencies. The daemon's session manager stays the owner of the sessions frames; everything else
//! a client sends goes through the registry here (on the blocking pool), and every push a unit makes on the core
//! [`EventBus`] reaches every client.
//!
//! What is wired: projects + project git + worktrees (infantry-projects), the board with its work half (Dispatcher:
//! starts, lanes, queues, the done protocol) over a session launcher and a workspace provider built on the session
//! manager and the projects' ticket branches, usage, mail and the notification units, scripting (tools, hooks,
//! timers, `mail.incoming`, exec), the plugin host (WASM daemon halves of `plugins/official`), and the tool frames
//! (`plugin_tools` / `plugin_tool_call`) over one tool catalog.

mod adapters;
mod answer_watch;
pub use adapters::DAEMON_STARTED;
pub mod remote_ws;
mod agent_frames;
mod agent_registry;
mod agent_tools;
pub mod armory;
mod harness_frames;
mod cli_locations;
mod harness_install;
pub mod host_frames;
pub mod installer;
pub mod sources;
pub mod project_files;
pub mod timeline;
pub mod plugins;
pub mod ui_bundles;
mod needs_input;
mod notify_kinds;
mod prompter;
pub mod wall_state;
mod legacy_seed;
mod config;
mod settings;
pub mod scope;
mod tools;
mod watch;
pub mod worktree_sweep;
mod worktree_root;

use crate::sessions::{Daemon, FrameUnits};
use crate::wire;
use infantry_board::{Board as TicketBoard, BoardUnit, Dispatcher, LocalOrchestrator};
use infantry_core::db::Db;
use infantry_core::frames::{Envelope, FrameCtx, FrameUnit, Refusal, Registry};
use infantry_core::bus::EventBus;
use infantry_mail::mail::mailbox::Mailbox;
use infantry_mail::mail::mailbox::MailLimits;
use infantry_mail::mail::router::{IncomingVerdict, MailRouter, RouterConfig};
use infantry_mail::mail::store::JsonMailStore;
use infantry_mail::notify::approvals::ApprovalRules;
use infantry_mail::notify::attention::AttentionStore;
use infantry_mail::notify::hub::{NotificationHub, NotificationSettings};
use infantry_mail::notify::prompts::{ApprovalRulesHook, PendingPrompts, TimeoutPolicy};
use infantry_mail::notify::push::{NotifyService, NotifySettings};
use infantry_mail::notify::questions::{Asker, OwnerQuestions, QuestionLimits};
use infantry_mail::notify::requests::{OsRequests, RequestLimits, SecretSink};
use infantry_mail::units::{AttentionUnit, MailUnit, NotificationsUnit, NotifyUnit, PromptsUnit, QuestionsUnit};
use infantry_mail::notify::units::{RequestsUnit, REQUEST};
use infantry_projects::git::SystemGit;
use infantry_projects::service::GitViewConfig;
use infantry_projects::Projects;
use infantry_scripting::dispatcher::ScriptDispatcher;
use infantry_scripting::engine::{ScriptEngines, ScriptLimits};
use infantry_scripting::exec::ExecTools;
use infantry_scripting::hooks::{BuiltinHook, HookStore, HooksConfig, IncomingMail, ScriptHooks};
use infantry_scripting::runlog::ScriptRunLog;
use infantry_scripting::store::{self as script_store, ScriptStore};
use infantry_scripting::tools::ScriptingTools;
use infantry_usage::service::UsageDeps;
use infantry_usage::{UsageService, UsageUnit};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub use tools::{Tools, COMMUNICATION_TOOLS, PLUGIN_TOOL_CALL};

/// Core bus capacity (frames + named events buffered per subscriber).
pub const BUS_CAPACITY: usize = 4096;
/// How often the mail router re-checks deferred wakes.
pub const MAIL_TICK_MS: u64 = 5_000;
/// How often the generic `clock.tick` bus event is emitted (plugins pump timers on it: the plugin ABI has no timer).
pub const CLOCK_TICK_MS: u64 = 1_000;
/// The named event of the daemon's clock, payload `{"at": <epoch ms>}`.
pub const CLOCK_TICK: &str = "clock.tick";
/// The shortest timer-hook period (`scripting.hooks.timerMinSeconds` default).
pub const TIMER_MIN_SECS: u64 = 60;
/// Where plugin daemon halves are installed (`<dir>/official/<Module>/module.json`); else `<exe dir>/plugins`.
pub const PLUGINS_DIR_ENV: &str = "INFANTRY_PLUGINS_DIR";
/// The repository ticket starts cut from when a project's own folder is not one.
pub const REPO_ENV: &str = "INFANTRY_REPO";

pub fn now_ms() -> i64 {
    crate::sessions::now_ms()
}

/// Everything the composition built; the daemon holds it as its [`FrameUnits`].
pub struct Composed {
    pub state_dir: PathBuf,
    pub db: Arc<Db>,
    pub bus: EventBus,
    pub registry: Registry,
    pub daemon: Arc<Daemon>,
    pub projects: Arc<Projects>,
    pub board: Arc<TicketBoard>,
    pub dispatcher: Arc<Dispatcher>,
    pub orchestrator: Arc<LocalOrchestrator>,
    pub usage: Arc<UsageService>,
    pub mail: Arc<MailRouter>,
    pub hooks: Arc<ScriptHooks>,
    pub tools: Arc<Tools>,
    pub knowledge: Arc<infantry_knowledge::Knowledge>,
    pub plugins: Option<Arc<infantry_plugin_host::PluginHost>>,
    /// WEBUI-1: the plugins' web UI halves (`GET /ui-plugins/...`) and the enable rule they are served by.
    pub ui_bundles: Arc<ui_bundles::UiBundles>,
    /// INSTALLER-1: the frames of plugins installed after start, asked after the registry.
    pub late: Arc<installer::LateUnits>,
    /// The open owner prompts (a new client is shown them).
    pub prompts: Arc<PendingPrompts>,
    /// WAKE-2: the one wake gate (board notices, tool mails) so one event wakes a session once.
    pub wake_gate: Arc<infantry_mail::notify::wake::WakeGate>,
    /// RR-7: what the runners plugin asks of this daemon to make a ticket's workspace on a remote runner.
    pub remote_host: Arc<dyn infantry_runner_source::remote::RemoteHost>,
    /// The account hub; `account_token` is answered from it for a consumer plugin.
    pub account: Arc<crate::account::Account>,
    /// The notification hub (the owner's notices and toasts).
    pub hub: Arc<NotificationHub>,
    pub milestones: Arc<infantry_mail::notify::milestones::MilestoneStore>,
    next_conn: AtomicU64,
}

fn clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    Arc::new(now_ms)
}

fn log_line(m: &str) {
    infantry_core::ilog!(info, "[infantry] {m}");
}

/// `<dir>` of a project (its `directory`), when it names one.
pub fn project_dir(projects: &Projects, id: &str) -> Option<PathBuf> {
    let p = projects.store.get(id).ok()?;
    let d = p.directory.trim();
    (!d.is_empty()).then(|| PathBuf::from(d))
}

fn plugins_dir() -> Option<PathBuf> {
    if let Some(d) = crate::auth::env(PLUGINS_DIR_ENV) {
        return Some(PathBuf::from(d));
    }
    crate::own_files::package_dir().map(|p| p.join("plugins"))
}

/// PLUGIN-AGENTS-1: the module.json `roles` of every installed, enabled module (any half, official or core tier).
fn module_roles(plugins_dir: &Option<PathBuf>, disabled: &plugins::Disabled) -> Vec<infantry_knowledge::roles::ModuleRoles> {
    host_frames::scan_modules(plugins_dir)
        .into_iter()
        .filter(|m| plugins::TIERS.contains(&m.tier.as_str()) && !disabled.contains(&m.id))
        .map(|m| {
            let roles = m.manifest.get("roles").cloned().and_then(|r| serde_json::from_value(r).ok()).unwrap_or_default();
            infantry_knowledge::roles::ModuleRoles { id: m.id, dir: Some(m.dir), roles }
        })
        .collect()
}

/// Seeds and marks the module roles; with [bus], every client then gets the new role list and bindings (the same `roles` and
/// `role_bindings` frames `role_list` / `role_binding_list` answer), so New agent shows or drops a plugin's agents live.
fn sync_module_roles(knowledge: &infantry_knowledge::Knowledge, plugins_dir: &Option<PathBuf>, disabled: &plugins::Disabled, bus: Option<&EventBus>) {
    let (written, problems) = knowledge.sync_module_roles(&module_roles(plugins_dir, disabled));
    if !written.is_empty() {
        log_line(&format!("plugin roles seeded: {}", written.join(", ")));
    }
    for p in problems {
        log_line(&format!("plugin role skipped: {p}"));
    }
    if let Some(bus) = bus {
        bus.publish(Envelope::new(infantry_protocol::frames::ROLES, serde_json::to_string(&knowledge.roles_with_avatars()).unwrap_or_default()));
        if let Ok(b) = knowledge.library.role_binding_list() {
            bus.publish(Envelope::new(infantry_protocol::frames::ROLE_BINDINGS, serde_json::to_string(&b).unwrap_or_default()));
        }
    }
}

/// PM-ROLE-1: the role catalog file of every module that declares one (`module.json` `roleCatalog`, a path inside the
/// module folder), in tier precedence order.
fn role_catalogs(plugins_dir: &Option<PathBuf>) -> Vec<PathBuf> {
    host_frames::scan_modules(plugins_dir)
        .into_iter()
        .filter_map(|m| {
            let rel = host_frames::s(&m.manifest, "roleCatalog");
            if rel.is_empty() || rel.contains("..") || Path::new(rel).is_absolute() {
                return None;
            }
            Some(m.dir.join(rel)).filter(|p| p.is_file())
        })
        .collect()
}

/// PM-ENFORCE-1: the role-policy file of every module that declares one (`module.json` `rolePolicy`).
fn role_policy_files(plugins_dir: &Option<PathBuf>) -> Vec<PathBuf> {
    host_frames::scan_modules(plugins_dir)
        .into_iter()
        .filter_map(|m| {
            let rel = host_frames::s(&m.manifest, "rolePolicy");
            if rel.is_empty() || rel.contains("..") || Path::new(rel).is_absolute() {
                return None;
            }
            Some(m.dir.join(rel)).filter(|p| p.is_file())
        })
        .collect()
}

/// Builds every unit over `daemon` and attaches them to it. Call inside the tokio runtime.
/// CHAT-IMG-2: an https image for the chat, at most `max` bytes, with a bounded wait.
fn fetch_image(url: &str, max: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(20)).redirects(3).build();
    let r = agent.get(url).call().map_err(|e| e.to_string())?;
    let mut b = Vec::new();
    r.into_reader().take(max as u64 + 1).read_to_end(&mut b).map_err(|e| e.to_string())?;
    if b.len() > max {
        return Err(format!("over the {} MB limit", max / (1024 * 1024)));
    }
    Ok(b)
}

pub fn build(daemon: &Arc<Daemon>, state_dir: &Path) -> Result<Arc<Composed>, String> {
    build_with_mode(daemon, state_dir, crate::mode::Mode::Both)
}

/// The mail limits as the settings hold them now (app scope): a number, or text with one in it; unset = the default.
fn mail_limits(settings: &settings::SettingsUnit) -> MailLimits {
    MailLimits::of(|k| settings.app(k).and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok()))))
}

/// [`build`] for a deployment mode: a runner daemon keeps the orchestration units only to refuse their frames.
pub fn build_with_mode(daemon: &Arc<Daemon>, state_dir: &Path, mode: crate::mode::Mode) -> Result<Arc<Composed>, String> {
    let handle = tokio::runtime::Handle::current();
    let db = Arc::new(Db::open(state_dir.join("infantry.db")).map_err(|e| format!("infantry.db: {e}"))?);
    // A fresh state dir: every table exists before any unit reads or adds its own.
    if crate::fresh_schema::ensure(&db).map_err(|e| format!("infantry.db: {e}"))? {
        log_line("infantry.db: a fresh database; the full schema was created");
    }
    let bus = EventBus::new(BUS_CAPACITY);
    for h in daemon.registry().all_except(daemon.harness.name()) {
        daemon.add_harness(h);
    }
    let repo = crate::auth::env(REPO_ENV).map(PathBuf::from);

    // ---- projects ------------------------------------------------------------------------------------------
    let projects = Arc::new(Projects::new(SystemGit::shared(), Some(db.clone()), GitViewConfig::default())?);
    let mut projects_unit = projects.projects_unit(repo.clone());
    {
        let d = daemon.clone();
        projects_unit.routing = Arc::new(move |rules| adapters::validate_routing(&d, rules));
        let d = daemon.clone();
        projects_unit.live_sessions = Arc::new(move |project: &str| {
            d.records().iter().filter(|r| r.live() && r.project_id.as_deref() == Some(project)).map(|r| (r.id.clone(), r.role.clone().unwrap_or_default())).collect()
        });
    }
    let mut git_unit = projects.git_unit();
    {
        let d = daemon.clone();
        git_unit.session_checkout = Arc::new(move |sid: &str| {
            let r = d.record(sid)?;
            Some(r.worktree_path.clone().filter(|p| !p.trim().is_empty()).unwrap_or(r.working_dir))
        });
    }
    // PATH-SCOPE-4: new ticket worktrees are cut under the worktree root (setting, else under the OS files root).
    {
        let s = settings::SettingsUnit { db: db.clone() };
        projects.branches.set_root(Arc::new(move || worktree_root::live(&s)));
    }
    // The worktree registry lives in memory: rebuild it from the persisted sessions (Kotlin's startup reconcile), or
    // the hello `worktrees` frame lists nothing after a restart or a migration.
    projects.worktrees.reconcile(&daemon.records().iter().filter_map(adapters::worktree_ref).collect::<Vec<_>>());
    let worktrees_unit = projects.worktrees_unit(repo.clone());

    // ---- usage ---------------------------------------------------------------------------------------------
    let usage = {
        let d = daemon.clone();
        let meters: infantry_usage::service::WorkerMeters = Arc::new(move || {
            d.records()
                .iter()
                .filter(|r| adapters::counts_as_worker(r))
                .map(|r| infantry_usage::pacing::meter_for(&r.provider, r.model.as_deref()))
                .collect()
        });
        let store: Arc<dyn infantry_usage::config::UsageStore> = Arc::new(settings::UsageSettingsStore(settings::SettingsUnit { db: db.clone() }));
        // PACE-UNIFY-1: the old private file's keys move into settings once (the file is kept).
        let moved = infantry_usage::config::migrate_file(&state_dir.join("usage-settings.json"), store.as_ref());
        if !moved.is_empty() {
            infantry_core::ilog!(info, "usage: copied {} from usage-settings.json into settings", moved.join(", "));
        }
        let mut deps = UsageDeps::new(state_dir, meters);
        deps.store = Some(store);
        let svc = UsageService::open(deps);
        // The Stats "Job watcher" line: the mail crate's watcher counters on the meter report.
        svc.set_watch_counts(Arc::new(|| infantry_mail::mail::watch_meter::WATCH_METER.counts()));
        svc
    };

    // ---- the board + its work half -------------------------------------------------------------------------
    let env = Arc::new(adapters::DaemonBoardEnv::new(daemon.clone(), projects.clone(), state_dir, usage.clone(), db.clone()));
    let board = Arc::new(TicketBoard::new(db.clone(), env.clone()));
    daemon.set_project_lookup(Arc::new(adapters::ProjectRuleLookup { board: board.clone(), projects: projects.clone() }));
    adapters::assign_missing_ticket_projects(&board, &projects);
    // RR-7: a remote runner's workspace is made by the runners plugin (set on the daemon at the composition root).
    let workspaces = Arc::new(adapters::DaemonWorkspaces { projects: projects.clone(), repo: repo.clone(), daemon: daemon.clone() });
    let launcher = Arc::new(adapters::DaemonLauncher { daemon: daemon.clone(), handle: handle.clone(), worktrees: projects.worktrees.clone(), projects: projects.clone(), repo: repo.clone() });
    daemon.observe(Arc::new(remote_ws::RemotePush { daemon: daemon.clone() }));
    let remote_host: Arc<dyn infantry_runner_source::remote::RemoteHost> = Arc::new(remote_ws::DaemonHost {
        daemon: daemon.clone(),
        projects: projects.clone(),
        repo: repo.clone(),
        setting: {
            let settings = settings::SettingsUnit { db: db.clone() };
            Arc::new(move |key| settings.app(key))
        },
    });
    let dispatcher = Dispatcher::new(board.clone(), workspaces, launcher, bus.clone());
    {
        let bus = bus.clone();
        board.spawn_auto_archive(move |e| {
            bus.publish(e);
        });
    }
    let orchestrator = Arc::new(LocalOrchestrator::with_dispatcher(dispatcher.clone(), bus.clone()));

    // ---- mail + notifications -------------------------------------------------------------------------------
    let mailbox = {
        // INFANTRY-MAIL-1: read on every send, so a change applies at once.
        use infantry_mail::mail::mailbox::now_ms;
        let s = settings::SettingsUnit { db: db.clone() };
        let limits = move || mail_limits(&s);
        Arc::new(Mailbox::with(Arc::new(JsonMailStore::in_state_dir(state_dir)), Arc::new(limits), Arc::new(now_ms), Arc::new(|| uuid::Uuid::new_v4().to_string())))
    };
    mailbox.load();
    let ticket_starter: Arc<dyn Fn(&str) -> Option<String> + Send + Sync> = {
        let b = board.clone();
        Arc::new(move |t: &str| b.started_by_of(t))
    };
    let dir = Arc::new(adapters::Directory { daemon: daemon.clone(), projects: projects.clone(), ticket_starter: ticket_starter.clone() });
    let turns = Arc::new(adapters::Turns { daemon: daemon.clone(), handle: handle.clone() });
    let mail = Arc::new(MailRouter::new(mailbox, dir, turns, Arc::new(RouterConfig::default)));
    MailUnit::attach_bus(&mail, bus.clone());
    {
        let h = handle.clone();
        mail.run_in_background(move |job| {
            h.spawn_blocking(job);
        });
    }

    let attention = Arc::new(AttentionStore::new(db.clone(), clock()).map_err(|e| format!("attention: {e}"))?);
    {
        let b = bus.clone();
        attention.set_broadcast(move |item| {
            b.publish(Envelope::new(infantry_protocol::frames::ATTENTION, serde_json::to_string(item).unwrap_or_default()));
        });
    }
    env.set_lead_notice(mail.clone(), attention.clone());
    let questions = Arc::new(
        OwnerQuestions::new(db.clone(), Arc::new(adapters::Questions { daemon: daemon.clone(), handle: handle.clone() }), Arc::new(QuestionLimits::default), clock())
            .map_err(|e| format!("questions: {e}"))?,
    );
    let asker_of: infantry_mail::notify::units::AskerOf = {
        let d = daemon.clone();
        Arc::new(move |sid: &str| match d.record(sid) {
            Some(r) => Asker { session_id: sid.into(), agent_id: r.agent_id.clone(), role: r.role.clone(), project_id: r.project_id.clone() },
            None => Asker { session_id: sid.into(), ..Default::default() },
        })
    };
    let rules = Arc::new(ApprovalRules::new(db.clone(), clock()).map_err(|e| format!("approval rules: {e}"))?);
    let prompts = {
        let d = daemon.clone();
        let hook: Arc<dyn ApprovalRulesHook> = rules.clone();
        Arc::new(PendingPrompts::new(Some(hook), Arc::new(move |sid: &str| d.record(sid).and_then(|r| r.project_id)), Arc::new(|_: &str| TimeoutPolicy::default()), clock()))
    };
    {
        let b = bus.clone();
        prompts.set_sink(move |ty, data, session| {
            let mut e = Envelope::new(ty, data);
            e.session_id = (!session.is_empty()).then(|| session.to_string());
            b.publish(e);
        });
    }
    // WALL-3: walled sessions run Git Bash from a private msys copy under the OS root (the wrapper makes it, once, and again
    // when Git changes), so a walled bash starts while an unwalled one is open. An operator's own env value wins.
    if std::env::var_os(infantry_wall::MSYS_DIR_ENV).is_none() {
        if let Some(d) = crate::build_root::wall_msys_dir(crate::build_root::os_files_root().as_deref()) {
            std::env::set_var(infantry_wall::MSYS_DIR_ENV, d);
        }
    }
    match crate::build_root::os_files_root() {
        Some(r) => infantry_core::ilog!(info, "[infantry] PATH-SCOPE-5: OS files root = {r}"),
        None => infantry_core::ilog!(warn, "[infantry] PATH-SCOPE-5: OS files root is NOT set ({} / {}): the folder guard allows only the owner's paths.allowed; nothing is guessed", crate::build_root::OS_ROOT_ENV, crate::build_root::OS_ROOT_ENV_FROM_OS),
    }
    legacy_seed::seed(&settings::SettingsUnit { db: db.clone() }, state_dir, !projects.store.list().is_empty());
    let who_daemon = Arc::downgrade(&daemon);
    // WALL-OFF-1: the wall log sits under the OS folder; the book of what each chat labelled survives a daemon restart.
    let wall_log = wall_state::WallLog::new(wall_state::log_dir(crate::build_root::os_files_root().as_deref(), state_dir));
    let wall_book = Arc::new(wall_state::WallBook::new(Some(state_dir.join("wall-book.json"))));
    daemon.set_prompter(Arc::new(prompter::SessionPrompter {
        who: Arc::new(move |s| who_daemon.upgrade().and_then(|d| d.record(s)).map(|r| (r.role, r.ticket_id)).unwrap_or_default()),
        state_dir: state_dir.to_path_buf(),
        prompts: prompts.clone(),
        settings: settings::SettingsUnit { db: db.clone() },
        wall: {
            let restart_daemon = Arc::downgrade(&daemon);
            prompter::WallParts {
                book: wall_book.clone(),
                log: wall_log.clone(),
                restart: Arc::new(move |s: &str| {
                    if let Some(d) = restart_daemon.upgrade() {
                        let _ = d.restart(s, true);
                    }
                }),
            }
        },
        handle: handle.clone(),
        roots: {
            // PATH-SCOPE-5: the OS files root (the launcher sets it) and the worktree root. A project folder is allowed only
            // inside them; one outside needs the owner's `paths.legacyProjectFolders` switch (or a `paths.allowed` entry).
            let (projects, s) = (projects.clone(), settings::SettingsUnit { db: db.clone() });
            Arc::new(move || {
                let legacy = s.app(prompter::LEGACY_PROJECTS_KEY).is_some_and(|v| v.as_bool() == Some(true) || v.as_str() == Some("true"));
                let dirs: Vec<String> = if legacy { projects.store.list().into_iter().map(|p| p.directory).collect() } else { Vec::new() };
                worktree_root::guard_roots(crate::build_root::os_files_root().as_deref(), worktree_root::live(&s).as_deref(), &dirs, legacy)
            })
        },
    }));
    // NEEDS-INPUT-1: the `session.needs_input` / `session.input_answered` hook events and the PM routing of a card.
    needs_input::wire(&prompts, &daemon, &db, &env, &bus);
    {
        let b = bus.clone();
        daemon.set_event_sink(Arc::new(move |name, payload| {
            b.emit(name, payload);
        }));
    }
    // The `notify.*` settings (Infantry_Notify module.json), read on every request so a change applies at once.
    let notify_settings = {
        let s = settings::SettingsUnit { db: db.clone() };
        move || {
            let d = NotifySettings::default();
            let txt = |k: &str| s.app(k).map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()));
            let num = |k: &str| s.app(k).and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|x| x.trim().parse().ok())));
            NotifySettings {
                enabled: s.app("notify.enabled").map(|v| v != serde_json::json!(false) && v != serde_json::json!("false")).unwrap_or(d.enabled),
                quiet_hours: txt("notify.quietHours").unwrap_or(d.quiet_hours),
                default_sound: txt("notify.defaultSound").unwrap_or(d.default_sound),
                milestone_sound: txt("notify.milestoneSound").unwrap_or(d.milestone_sound),
                queue_max_age_minutes: num("notify.queueMaxAgeMinutes").filter(|n| *n >= 0).unwrap_or(d.queue_max_age_minutes),
                queue_max: num("notify.queueMax").filter(|n| *n >= 0).map(|n| n as usize).unwrap_or(d.queue_max),
                max_sound_bytes: num("notify.maxSoundBytes").filter(|n| *n >= 0).map(|n| n as usize).unwrap_or(d.max_sound_bytes),
            }
        }
    };
    let notify = Arc::new(NotifyService::new(state_dir.to_path_buf(), Arc::new(notify_settings), clock(), Arc::new(adapters::minute_of_day)));
    env.set_notify(notify.clone());
    {
        let b = bus.clone();
        // Kotlin NOTIFY-1: devices listen for `notify_push` (the request frame `notify` only answers its sender).
        notify.set_push(move |m| {
            b.publish(Envelope::new(infantry_mail::notify::push::NOTIFY_PUSH, serde_json::to_string(m).unwrap_or_default()));
        });
    }
    // NOTIFY-ONE-1: the hub reads its settings on every post (the `notifications.*` keys, `notify.quietHours`,
    // `notify.enabled`) and the same clock and minute of the day as the owner-notice service, so quiet hours hold.
    let hub_settings = {
        let s = settings::SettingsUnit { db: db.clone() };
        move || NotificationSettings::of(|k| s.app(k).filter(|v| !v.is_null()).map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())))
    };
    let hub = Arc::new(NotificationHub::with(Arc::new(hub_settings), clock(), Arc::new(|| Some(adapters::minute_of_day()))));
    {
        let b = bus.clone();
        hub.set_broadcast(move |ty, data| {
            b.publish(Envelope::new(ty, data));
        });
    }
    // Each question change is a `question` frame. ASK-GLOBAL-1: an open question is also an owner notice on the bus
    // (toast + OS notification, sticky until resolved), and its resolution dismisses that notice on every client.
    {
        let (b, h, d) = (bus.clone(), hub.clone(), daemon.clone());
        questions.set_sink(move |q| {
            b.publish(Envelope::new(infantry_protocol::frames::QUESTION, serde_json::to_string(q).unwrap_or_default()));
            let ticket = d.record(&q.session_id).and_then(|r| r.ticket_id);
            match infantry_mail::notify::questions::question_notice(q, ticket.as_deref()) {
                Some(n) => {
                    h.post(n, infantry_mail::notify::questions::NOTICE_SOURCE);
                }
                None => h.dismissed(&infantry_mail::notify::questions::notice_id(&q.id)),
            }
        });
    }
    // ASK-GLOBAL-1: mail is the owner's channel. A new mail to the owner is a notice (toast + OS notification); reading it
    // dismisses the notice on every client; unread owner mail and open questions older than `notifications.escalateAfterMin`
    // are escalated once as an urgent notice, so nothing aimed at the owner ends silently.
    {
        use infantry_mail::mail::unit::{MAIL_CHANGED_EVENT, MAIL_SENT_EVENT};
        use infantry_mail::notify::owner_notices as on;
        let (h, d, mut rx) = (hub.clone(), daemon.clone(), bus.subscribe_events());
        handle.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(e) if e.name == MAIL_SENT_EVENT || e.name == MAIL_CHANGED_EVENT => {
                        let Ok(m) = serde_json::from_value::<infantry_mail::mail::message::Message>(e.payload) else { continue };
                        if e.name == MAIL_SENT_EVENT {
                            // A session sender is named by its agent (else role), not its id.
                            let label = d.record(&m.from).and_then(|r| r.agent_id.or(r.role));
                            if let Some(n) = on::mail_notice(&m, label.as_deref()) {
                                h.post(n, on::MAIL_SOURCE);
                            }
                        } else if m.read() && infantry_mail::mail::message::is_owner_address(&m.to) {
                            h.dismissed(&on::mail_notice_id(&m.id));
                        }
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        });
        let (h, m, q, s, now, d) = (hub.clone(), mail.clone(), questions.clone(), settings::SettingsUnit { db: db.clone() }, clock(), daemon.clone());
        handle.spawn(async move {
            let mut escalated = std::collections::HashSet::new();
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(on::ESCALATE_CHECK_MS));
            loop {
                tick.tick().await;
                let after_min = s.app(on::ESCALATE_AFTER_MIN_KEY).and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok()))).unwrap_or(on::DEFAULT_ESCALATE_AFTER_MIN);
                let mail: Vec<_> = m.mailbox().all().into_iter().filter(|x| infantry_mail::mail::message::is_owner_address(&x.to)).collect();
                let label = |from: &str| d.record(from).and_then(|r| r.agent_id.or(r.role));
                for n in on::overdue(&mail, &q.list(), now(), after_min * 60_000, &mut escalated, &label) {
                    h.post(n, "escalation");
                }
            }
        });
    }
    // PARITY-AUDIT-1 #15: a ticket marked with `infantry_notify_milestone` posts ONE milestone notice when it enters done.
    let milestones = Arc::new(infantry_mail::notify::milestones::MilestoneStore::new(db.clone()).map_err(|e| format!("milestones: {e}"))?);
    {
        let (m, h, mut rx) = (milestones.clone(), hub.clone(), bus.subscribe_events());
        handle.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(e) if e.name == "ticket.done" => {
                        let id = e.payload["ticketId"].as_str().unwrap_or_default().to_string();
                        if m.take(&id).is_some() {
                            h.post(milestone_notice(&id, e.payload["projectId"].as_str()), "milestone");
                        }
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        });
    }

    // BOARD-CHECKOUT-1: a ticket entering done may let the queue reach a checkout; a fired checkout is an owner notice
    // (source `checkout`: the app plays `notify.checkoutSound` for it).
    {
        let (d, h, mut rx) = (dispatcher.clone(), hub.clone(), bus.subscribe_events());
        handle.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(e) if e.name == infantry_board::dispatch::CHECKOUT_EVENT => {
                        h.post(checkout_notice(&e.payload), "checkout");
                    }
                    Ok(e) if e.name == "ticket.done" || (e.name == "ticket.moved" && e.payload["to"] == "done") => {
                        let (d, p) = (d.clone(), e.payload["projectId"].as_str().map(str::to_string));
                        let _ = tokio::task::spawn_blocking(move || d.checkouts_reached(p.as_deref())).await;
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        });
    }

    // ---- knowledge (roles, traits, skills, prompts, avatars) and the secrets vault ------------------------
    // PM-ROLE-1: role texts come from the plugins that ship a catalog (module.json `roleCatalog`); core holds none.
    let role_bundle = {
        let (bundle, problems) = infantry_knowledge::roles::plugin_bundle(&role_catalogs(&plugins_dir()));
        for p in problems {
            log_line(&format!("role catalog skipped: {p}"));
        }
        bundle
    };
    let knowledge = Arc::new(infantry_knowledge::Knowledge::open_with_roles(db.clone(), state_dir, Arc::new(adapters::KnowledgePorts { daemon: daemon.clone() }), role_bundle));
    knowledge.attach_bus(bus.clone()); // ROLES-PUSH-1: MCP role edits reach the UI like the frames do
    {
        let roles = knowledge.roles.clone();
        daemon.set_role_brief(Arc::new(move |id: &str| roles.role(id).filter(|r| !r.disabled).map(|r| r.persona)));
    }
    {
        // ASSISTANT-1: the installation's Assistant plays the role `assistant.role` names (default: the catalog's `assistant`)
        // and runs on that role's binding (Roles > binding: harness, model, effort); no binding = the harness defaults.
        let (library, app_settings) = (knowledge.library.clone(), settings::SettingsUnit { db: db.clone() });
        daemon.set_assistant_spec(Arc::new(move || {
            let named = app_settings.app(crate::sessions::ASSISTANT_ROLE_KEY).and_then(|v| v.as_str().map(|r| r.trim().to_lowercase())).filter(|r| !r.is_empty());
            let role = named.unwrap_or_else(|| crate::sessions::ASSISTANT_ROLE.to_string());
            let bound = library.role_binding_get(&role).ok();
            let pick = |f: fn(&infantry_knowledge::library::RoleBinding) -> &Option<String>| bound.as_ref().and_then(|b| f(b).clone());
            crate::sessions::AssistantSpec { provider: pick(|b| &b.provider), model: pick(|b| &b.model), effort: pick(|b| &b.effort), role }
        }));
    }
    {
        // WORK-ENV-1: temp and build folders of every local session and run, inside the OS files folder; one setting moves it.
        let work_settings = settings::SettingsUnit { db: db.clone() };
        daemon.set_work_env(Arc::new(move || {
            let root = work_settings.app(crate::work_env::ROOT_KEY).and_then(|v| v.as_str().map(str::to_string));
            crate::work_env::resolve_root(root.as_deref(), &|k| std::env::var(k).ok()).map(|r| crate::work_env::vars(&r)).unwrap_or_default()
        }));
    }
    {
        // WORKSPACE-1: the OS home folder (`workspace.root`) where a no-project session gets its own folder.
        let app_settings = settings::SettingsUnit { db: db.clone() };
        daemon.set_workspace_spec(Arc::new(move || {
            let root = app_settings.app(crate::sessions::WORKSPACE_ROOT_KEY).and_then(|v| v.as_str().map(str::to_string));
            let keep = app_settings.app(crate::sessions::WORKSPACE_KEEP_KEY).and_then(|v| v.as_bool());
            crate::sessions::workspace::spec_from(root, keep)
        }));
    }
    {
        // PM-ENFORCE-1: the role-policy files of the modules (`rolePolicy`), and the settings that turn an entry off.
        let policy_settings = settings::SettingsUnit { db: db.clone() };
        daemon.set_role_policy(Arc::new(move |role, project| {
            let files: Vec<String> = role_policy_files(&plugins_dir()).iter().filter_map(|p| std::fs::read_to_string(p).ok()).collect();
            let d = serde_json::json!({"role": role, "project": project});
            crate::role_policy::env_for(&files, role, &|k| match policy_settings.resolve(k, &d)["value"].clone() {
                serde_json::Value::Null => None,
                v => Some(v),
            })
        }));
    }
    {
        // PARITY-AUDIT-1 #28: the start allowlists (app settings; empty = everything allowed).
        let allow_settings = settings::SettingsUnit { db: db.clone() };
        daemon.set_start_allow(Arc::new(move || {
            let p = |k| crate::start_allow::patterns(allow_settings.app(k).as_ref());
            (p(crate::start_allow::MODELS_KEY), p(crate::start_allow::ROLES_KEY))
        }));
    }
    let vault_projects = projects.clone();
    // The harness keys and sign-ins (api key, subscription token) live in the vault; the closures reach the credentials
    // once they exist (they need the vault's keystore).
    let creds_cell: Arc<std::sync::OnceLock<Arc<crate::harness::credentials::HarnessCredentials>>> = Arc::default();
    let vault_deps = {
        let (known, login) = (creds_cell.clone(), creds_cell.clone());
        infantry_vault::handler::HandlerDeps {
            extra_known: Arc::new(move || known.get().map(|c| c.known()).unwrap_or_default()),
            login: Arc::new(move |name, action, text| match login.get() {
                Some(c) => c.login(name, action, text),
                None => Err("the daemon is still starting".into()),
            }),
            ..Default::default()
        }
    };
    let vault = Arc::new(infantry_vault::unit::VaultUnit::open(
        state_dir,
        Default::default(),
        vault_deps,
        Arc::new(move |p: Option<&str>| p.and_then(|p| project_dir(&vault_projects, p))),
    ));

    let creds = {
        let settings = settings::SettingsUnit { db: db.clone() };
        let c = crate::harness::credentials::HarnessCredentials::new(
            daemon.registry().all_neutral(),
            vault.keystore().clone(),
            Arc::new(move |key| settings.app(key).and_then(|v| v.as_str().map(str::to_string))),
        );
        let _ = creds_cell.set(c.clone());
        let for_sessions = c.clone();
        daemon.set_provider_env(Arc::new(move |provider| for_sessions.session_env(provider)));
        // HARNESS-OVERRIDE-USE-1: a session starts the CLI the owner saved with cli_location_set, when one is saved.
        let overrides = cli_locations::DbOverrides(db.clone());
        daemon.set_cli_override(Arc::new(move |id| overrides.get(id)));
        // The default context limit of a session with no pin: `limits.session.defaultContextTokens`, scoped role > project > app.
        let ctx_settings = settings::SettingsUnit { db: db.clone() };
        daemon.set_context_default(Arc::new(move |project, role| settings::default_context_limit(&ctx_settings, project, role)));
        // BUILD-ROOT-1: `paths.buildRoot` (else <OS files root>/Dev/work/build-root); read per start.
        let build_settings = settings::SettingsUnit { db: db.clone() };
        daemon.set_build_root(Arc::new(move || {
            let set = build_settings.app(crate::build_root::SETTING_KEY).and_then(|v| v.as_str().map(String::from));
            crate::build_root::resolve_root(set.as_deref(), crate::build_root::os_files_root().as_deref())
        }));
        // BUILD-ROOT-2: the manifest of every build-root folder this daemon makes; cleanup deletes only what it lists.
        match crate::build_manifest::Manifest::open(db.clone()) {
            Ok(m) => daemon.set_build_manifest(Arc::new(m)),
            Err(why) => infantry_core::ilog!(warn, "[infantry] build manifest unavailable, build folders are NOT cleaned up: {why}"),
        }
        // RR-6: what a start on a remote runner lends (the harness key, project secrets, a git token).
        let lender = crate::lender::Lender {
            setting: Arc::new({
                let settings = settings::SettingsUnit { db: db.clone() };
                move |key| settings.app(key)
            }),
            keystore: vault.keystore().clone(),
            harness_env: Arc::new({
                let c = c.clone();
                move |provider| c.session_env(provider)
            }),
        };
        daemon.set_lender(Arc::new(lender));
        c
    };
    // USAGE-PREPAID-1: descriptor credential locations named `secret` resolve through the same vault the
    // harness provider keys use (the env/file locations are read by infantry-usage itself).
    {
        let ks = vault.keystore().clone();
        usage.set_secret_resolver(Arc::new(move |name: &str| {
            ks.resolve(name, None).ok().flatten().and_then(|f| f.get(infantry_vault::keystore::VALUE_FIELD).cloned())
        }));
    }

    // ---- the MCP registry: owned + plugin servers, grants, per-session plans (walled by default) ------------
    let mcp = {
        let ks = vault.keystore().clone();
        let secret: crate::mcp::SecretFn = Arc::new(move |name, project| ks.resolve(name, project).ok().flatten().and_then(|f| f.get(infantry_vault::keystore::VALUE_FIELD).cloned()));
        let d = daemon.clone();
        let session: crate::mcp::SessionFn = Arc::new(move |id| d.record(id).map(|r| crate::mcp::SessionCtx::of(&r)));
        let pdir = plugins_dir();
        let plugin_servers: crate::mcp::PluginServersFn = Arc::new(move || pdir.as_deref().map(crate::mcp::plugin_servers).unwrap_or_default());
        Arc::new(crate::mcp::Registry::new(state_dir, secret, plugin_servers, session))
    };
    daemon.set_mcp(mcp.clone());
    // No shared cargo target: every worktree builds in its own `target` (a shared one is locked by cargo, so workers
    // would wait on each other). The sweep deletes a finished ticket's target folders.

    // ---- the account hub: providers modules declare, device sign-in, refresh tokens in the vault ----------
    let account = crate::account::Account::new(
        plugins_dir().as_deref().map(|d| crate::account::declared_providers(d, &crate::build_env::current(), &|m| log_line(m))).unwrap_or_default(),
        Arc::new(crate::account::UreqHttp),
        Arc::new(crate::account::VaultTokens { keystore: vault.keystore().clone() }),
    );
    let account = {
        let sdb = db.clone();
        account.with_settings(move |k| {
            let raw: Option<String> = sdb
                .read(|c| c.query_row("SELECT value FROM settings WHERE key = ?1", [k], |r| r.get::<_, String>(0)).map(Some).or_else(|e| match e { rusqlite::Error::QueryReturnedNoRows => Ok(None), e => Err(e) }))
                .ok()
                .flatten();
            // A text or a number (`account.cacheSeconds` may be stored as either).
            raw.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).and_then(|v| v.as_str().map(String::from).or_else(|| v.as_f64().map(|n| n.to_string())))
        })
    };
    // A refused refresh (invalid_grant) forgets the sign-in and says so: "Signed out of X" with a Sign in action.
    let account = {
        let hub = hub.clone();
        account.with_notice(move |n| {
            hub.post(
                infantry_mail::notify::hub::Notification {
                    title: n.title.clone(),
                    body: n.body.clone(),
                    level: infantry_mail::notify::hub::NotificationLevel::Warning,
                    dedupe_key: Some(n.dedupe_key.clone()),
                    actions: vec![infantry_mail::notify::hub::NotificationAction { id: n.action_id.clone(), label: "Sign in".into() }],
                    ..Default::default()
                },
                "account",
            );
        })
    };
    {
        // The notice's Sign in action starts a new device sign-in; the Account panel shows its code from account_status.
        let (a, bus) = (account.clone(), bus.clone());
        hub.on_action("account", move |e| {
            let Some(provider) = e.action_id.strip_prefix("account.sign_in.") else { return };
            let done_bus = bus.clone();
            match crate::account::Account::sign_in_and_poll(&a, Some(provider), move |s| { done_bus.publish(Envelope::new(crate::account::frames::STATUS, s.to_string())); }) {
                Ok(_) => {
                    if let Ok(s) = a.status(Some(provider), false) {
                        bus.publish(Envelope::new(crate::account::frames::STATUS, s.to_string()));
                    }
                }
                Err(why) => log_line(&format!("account: the Sign in action failed: {why}")),
            }
        });
    }

    // ---- pods: DAGs of unattended sessions; open pods from the last run are INTERRUPTED -------------------
    let pods = crate::pods::Pods::new(db.clone(), Arc::new(adapters::PodSessions { daemon: daemon.clone(), bus: bus.clone() }));
    let interrupted = pods.recover();
    if !interrupted.is_empty() {
        log_line(&format!("pods interrupted by the restart: {}", interrupted.len()));
    }
    daemon.observe(Arc::new(crate::pods::PodObserver::new(pods.clone())));

    // ---- the tool catalog + scripting ---------------------------------------------------------------------
    let agent_registry = Arc::new(agent_registry::AgentRegistry { plugins_dir: plugins_dir(), roles: knowledge.roles.clone(), state_dir: state_dir.to_path_buf() });
    let tools = Arc::new(Tools::new(daemon.clone()));
    let runs = {
        let p = projects.clone();
        crate::run::RunManager::new(state_dir, daemon.cfg.default_cwd.clone(), bus.clone(), daemon.clone(), Arc::new(move |id: &str| project_dir(&p, id)))
    };
    runs.set_extras(crate::run::prep::Extras { vault: vault.clone(), projects: projects.clone() });
    tools.set_runs(runs.clone());
    // The OS request queue: composed forms; a hidden field is written to the keystore and nowhere else.
    let os_requests = Arc::new(
        OsRequests::new(db.clone(), Arc::new(adapters::Questions { daemon: daemon.clone(), handle: handle.clone() }), Arc::new(KeystoreSink(vault.keystore().clone())), RequestLimits::default(), clock())
            .map_err(|e| format!("requests: {e}"))?,
    );
    {
        let b = bus.clone();
        os_requests.set_sink(move |r| {b.publish(Envelope::new(REQUEST, serde_json::to_string(r).unwrap_or_default()));});
    }
    {
        let p = projects.clone();
        tools.set_agents(Arc::new(agent_tools::AgentTools {
            daemon: daemon.clone(),
            work: dispatcher.clone(),
            bus: bus.clone(),
            usage: usage.clone(),
            mail: mail.clone(),
            registry: agent_registry.clone(),
            pods: pods.clone(),
            attention: attention.clone(),
            requests: os_requests.clone(),
            asker_of: asker_of.clone(),
            project_dir: Arc::new(move |id: &str| project_dir(&p, id)),
            wake_gate: env.wake_gate(),
            settings: settings::SettingsUnit { db: db.clone() },
            prompts: prompts.clone(),
            questions: questions.clone(),
            hub: hub.clone(),
            milestones: milestones.clone(),
        }));
    }
    tools.set_knowledge(knowledge.clone());
    let engines = ScriptEngines::standard();
    let exts = engines.extensions();
    let global_dir = state_dir.join("global-scripts");
    let project_dirs: script_store::ProjectDirs = {
        let p = projects.clone();
        Arc::new(move |id: &str| project_dir(&p, id).map(|d| d.join(".infantry")))
    };
    let ext_list = exts.clone();
    // Scripts live in the database (title, description, versions, stats); the folders are read once by the import below.
    let library = Arc::new(infantry_scripting::library::ScriptLibrary::new(db.clone()).map_err(|e| format!("script library: {e}"))?);
    let scripts = ScriptStore::new(project_dirs.clone(), Arc::new(move || ext_list.clone())).with_library(library.clone());
    {
        let known: Vec<(String, PathBuf)> = projects.store.list().into_iter().filter_map(|p| Some((p.id.clone(), project_dir(&projects, &p.id)?.join(".infantry")))).collect();
        for line in library.migrate_files(Some(&global_dir), Some(&state_dir.join("global-hooks.json")), &known, &exts) {
            log_line(&line);
        }
        let seeded = script_store::seed_library(&library, &script_store::bundled(), &log_line);
        if !seeded.is_empty() {
            log_line(&format!("bundled scripts seeded into the library: {}", seeded.join(", ")));
        }
    }
    let host: Arc<dyn infantry_scripting::host::ScriptHost> = tools.clone();
    let script_dispatcher = {
        let s = settings::SettingsUnit { db: db.clone() };
        // `scripting.aliases` is data, read on every run; unset means the shipped table (MOVE-1).
        let aliases = move || {
            let stored = s.app("scripting.aliases").map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()));
            infantry_scripting::dispatcher::effective_aliases(stored.as_deref())
        };
        ScriptDispatcher::new(host, Arc::new(aliases), Arc::new(|| 3))
    };
    let hook_store = Arc::new(HookStore::new(project_dirs, Some(state_dir.join("global-hooks.json"))).with_library(library.clone()));
    env.set_hooks(hook_store.clone());
    let run_log = Arc::new(ScriptRunLog::new(Arc::new(|| 200), Arc::new(infantry_scripting::runlog::now_ms), Some(library.clone() as Arc<dyn infantry_scripting::runlog::RunStore>)));
    let project_ids: Arc<dyn Fn() -> Vec<String> + Send + Sync> = {
        let p = projects.clone();
        Arc::new(move || p.store.list().into_iter().map(|p| p.id).collect())
    };
    let tip: Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync> = {
        let p = projects.clone();
        Arc::new(move |project: &str, branch: &str| infantry_scripting::hooks::git_tip(&project_dir(&p, project)?, branch))
    };
    let hooks = Arc::new(ScriptHooks::new(
        hook_store.clone(),
        scripts.clone(),
        engines.clone(),
        script_dispatcher.clone(),
        run_log.clone(),
        HooksConfig {
            projects: project_ids,
            tip,
            log: Arc::new(log_line),
            builtins: Arc::new(BuiltinHook::shipped),
            executor: infantry_scripting::hooks::Executor::Tokio(handle.clone()),
            ..HooksConfig::default()
        },
    ));
    // Plugin settings (`scripting.exec.*`, `scripting.hooks.*`) are app-scope rows of the SAME settings table Kotlin wrote,
    // so the owner's effective behaviour survives the migration. A string is read raw, any other JSON as its text.
    let script_config: Arc<dyn Fn(&str) -> Option<String> + Send + Sync> = {
        let s = settings::SettingsUnit { db: db.clone() };
        Arc::new(move |k: &str| s.app(k).map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())))
    };
    let exec = {
        let p = projects.clone();
        Arc::new(ExecTools::new(script_config.clone(), Arc::new(move |id: &str| project_dir(&p, id)), Some(bus.clone()), Arc::new(log_line)))
    };
    {
        // PARITY-AUDIT-1 #10: an exec job's `progress` reports land on the calling session's card.
        let d = Arc::downgrade(&daemon);
        exec.set_progress_sink(Arc::new(move |sid: &str, report: serde_json::Value| {
            if let Some(d) = d.upgrade() {
                let _ = d.apply_progress(sid, &report);
            }
        }));
    }
    timeline::wire(&run_log, &bus);
    daemon.observe(Arc::new(timeline::WakeObserver { run_log: run_log.clone() }));
    let build_settings = settings::SettingsUnit { db: db.clone() };
    let timeline_unit = timeline::TimelineUnit {
        run_log: run_log.clone(),
        bus: bus.clone(),
        // BUILD-CARD-1: `limits.buildCard.lines` (0 = no build cards).
        build_lines: Arc::new(move || build_settings.app(timeline::BUILD_LINES_SETTING).and_then(|v| v.as_u64()).unwrap_or(timeline::BUILD_LINES_DEFAULT) as usize),
    };
    let chat = {
        let (d, p, w, h) = (daemon.clone(), projects.clone(), daemon.clone(), handle.clone());
        infantry_scripting::chat::ChatTools::new(
            run_log.clone(),
            Arc::new(move |s: &str| d.record(s)?.project_id),
            Arc::new(move |id: &str| project_dir(&p, id)),
            Arc::new(move |s: &str, t: &str| {
                let _rt = h.enter();
                w.deliver(s, t)
            }),
            script_config.clone(),
            Arc::new(|| now_ms() as u64),
        )
        .with_starter_of({
            // CHAT-IMG-4: the session that spawned the caller, else the session that started its ticket (a board start).
            let (d, t) = (daemon.clone(), ticket_starter.clone());
            Arc::new(move |s: &str| adapters::starter_of(&d, t.as_ref(), s))
        })
        .with_projectless(
            {
                let d = daemon.clone();
                Arc::new(move |s: &str| d.record(s).is_some_and(|r| r.project_id.as_deref().is_none_or(|p| p.trim().is_empty())))
            },
            state_dir.join("uploads"),
        )
        .with_fetch(Arc::new(fetch_image))
        .with_denied(vec![state_dir.to_path_buf()])
    };
    let manager = Arc::new(infantry_scripting::manage::ScriptManager {
        library: library.clone(),
        hooks: hook_store.clone(),
        engines: engines.clone(),
        plugins: None,
        min_every_sec: {
            let c = script_config.clone();
            Arc::new(move || c("scripting.hooks.minEverySec").and_then(|v| v.trim().parse().ok()).unwrap_or(10))
        },
    });
    let scripts_unit = infantry_scripting::unit::ScriptsUnit { manager: manager.clone(), host: tools.clone() };
    tools.set_scripting(ScriptingTools {
        manager: Some(manager),
        chat,
        engines,
        store: scripts,
        hooks: hook_store,
        dispatcher: script_dispatcher,
        run_log: run_log.clone(),
        exec: exec.clone(),
        limits: Arc::new(ScriptLimits::default),
        config: script_config.clone(),
    });
    {
        let h = hooks.clone();
        mail.on_incoming(move |m| {
            let im = IncomingMail {
                id: m.id.clone(),
                from: m.from.clone(),
                to: m.to.clone(),
                subject: m.subject.clone(),
                body: m.body.clone(),
                recipient_session_id: Some(m.to.clone()),
                thread_id: Some(m.thread_id.clone()),
                ..Default::default()
            };
            match h.incoming(&im) {
                Some(v) if v.handled => IncomingVerdict::Handled,
                Some(v) => v.text.map(IncomingVerdict::Replace).unwrap_or(IncomingVerdict::Pass),
                None => IncomingVerdict::Pass,
            }
        });
    }

    // ---- plugins ------------------------------------------------------------------------------------------
    let disabled = Arc::new(plugins::Disabled::load(state_dir));
    // BOOT-SPLASH-1: the boot steps. INSTALLER-1: the install seam names where plugins come from and which plugin
    // bootstraps (all data: the environment, the `plugins.*` settings, a manifest flag; core names no plugin). A daemon
    // with nothing installed gets that plugin from the bundled folder before the plugins load.
    let boot = crate::boot::BootState::new(Some(bus.clone()));
    let late = Arc::new(installer::LateUnits::default());
    let install_config = {
        let settings = settings::SettingsUnit { db: db.clone() };
        let config = installer::config(&plugins_dir(), &|k| settings.app(k));
        if let Some(id) = installer::ensure_bootstrap(&plugins_dir(), &config) {
            log_line(&format!("nothing is installed: {id} installed as the bootstrap plugin"));
        }
        config
    };
    let bundled_dir = install_config.bundled.clone();
    let plugin_sources = Arc::new(sources::SourceStore::load(state_dir));
    plugin_sources.set_max_bytes(sources::limit_of(settings::SettingsUnit { db: db.clone() }.app(sources::MAX_FILE_BYTES_KEY)));
    // PLUGIN-SRC-1: the sources a host starts with come from a data file the release stages beside the plugins
    // (core names none). A clone can take a while, so it runs off the boot path; the list shows it once added.
    // SRC-SEED-1: in OS-app mode the plugins dir is `<state>/plugins-installed` (modules only), so the file is also
    // looked for in the bundled folder the package ships.
    if let Some(defaults) = sources::defaults_file(std::env::var_os(sources::DEFAULTS_ENV).map(PathBuf::from), &[plugins_dir(), bundled_dir.clone()]) {
        let store = plugin_sources.clone();
        std::thread::spawn(move || {
            for line in store.seed_defaults(&defaults) {
                log_line(&format!("default plugin source {line}"));
            }
        });
    }
    let plugin_set = plugins::start(state_dir, plugins_dir(), bus.clone(), handle.clone(), disabled.clone(), plugins::InstallSeam { config: install_config, boot: boot.clone(), late: late.clone(), sources: plugin_sources.clone(), signers: Arc::new(sources::Signers::load(state_dir)) });
    let plugin_host = plugin_set.as_ref().map(|p| p.host.clone());
    // PLUGIN-AGENTS-1: the roles the enabled modules declare become agents now, and again after every enable, disable,
    // install or uninstall (`modules.changed`); a removed module's roles read disabled and leave New agent.
    sync_module_roles(&knowledge, &plugins_dir(), &disabled, None);
    {
        let (k, d, b, mut rx) = (knowledge.clone(), disabled.clone(), bus.clone(), bus.subscribe_events());
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(e) if e.name == plugins::MODULES_CHANGED => {
                        let (k, d, b) = (k.clone(), d.clone(), b.clone());
                        let _ = tokio::task::spawn_blocking(move || sync_module_roles(&k, &plugins_dir(), &d, Some(&b))).await;
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });
    }
    let bundles = Arc::new(ui_bundles::UiBundles { plugins_dir: plugins_dir(), plugins: plugin_host.clone(), disabled });
    tools.set_plugins(plugin_host.clone());
    // The core steps are done; the installer step is done once the bootstrap plugin is (plugins::start loaded it, or
    // recorded in `bootstrap.error` why it could not start), or at once when this daemon has none. The UI-plugin step
    // (BOOT-CHAIN-1) is done once the UI plugin is installed; without it the daemon is in bootstrap mode and the clients
    // draw the installer, so the step ends there too and the splash gives way to it, never to a blank window.
    boot.finish("core");
    boot.finish("installer");
    boot.finish("ui");
    {
        let statuses = plugin_host.as_ref().map(|h| h.statuses()).unwrap_or_default();
        let loaded = statuses.values().filter(|s| s.as_str() == "loaded").count();
        boot.plugins(loaded, statuses.len());
    }

    // ---- the registry --------------------------------------------------------------------------------------
    let requests_unit = RequestsUnit::new(os_requests.clone(), questions.clone(), prompts.clone(), asker_of.clone());
    let mut registry = Registry::new();
    // The board family (tickets, pipeline, pods, mail, knowledge records) lives on the orchestrator.
    let board_side = |u: Arc<dyn FrameUnit>| -> Arc<dyn FrameUnit> { if mode.has_board() { u } else { Arc::new(crate::mode::ModeGated { inner: u }) } };
    let sweep = Arc::new(worktree_sweep::WorktreeSweep::new(board.clone(), projects.clone(), daemon.clone(), settings::SettingsUnit { db: db.clone() }, repo.clone()));
    {
        let s = sweep.clone();
        *worktrees_unit.stale.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || s.report_json()));
        let c = sweep.clone();
        *worktrees_unit.cleanup.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move |dry| c.cleanup_json(dry)));
        let sp = sweep.clone();
        *worktrees_unit.space.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || sp.space_json()));
    }
    tools.set_worktree_sweep(sweep.clone());
    if mode.has_board() {
        sweep.clone().spawn();
    }
    // ARMORY-1: the update check for installed apps and the shell, on its own thread (never in a client).
    let armory = {
        let settings = settings::SettingsUnit { db: db.clone() };
        armory::ArmoryUnit::new(state_dir, Arc::new(move |k: &str| settings.app(k)), bus.clone())
    };
    // The `daemon` restart class: the daemon exits shortly after the answer; the app's supervisor starts it again and the window reconnects.
    armory.set_restart(Arc::new(|| {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(800));
            std::process::exit(0);
        });
    }));
    {
        let hub = hub.clone();
        armory.set_notifier(Arc::new(move |title, body| {
            hub.post(infantry_mail::notify::hub::Notification { title: title.into(), body: body.into(), level: infantry_mail::notify::hub::NotificationLevel::Error, ..Default::default() }, "armory");
        }));
    }
    armory.clone().spawn();
    // DAEMON-HANG-1: the hang watchdog reads its limits from the settings and raises a hang as an error notice.
    {
        let settings = settings::SettingsUnit { db: db.clone() };
        daemon.health.hangs.set_settings(Arc::new(move |k: &str| settings.app(k)));
        let hub = hub.clone();
        daemon.health.hangs.set_notice(Arc::new(move |title, body| {
            hub.post(infantry_mail::notify::hub::Notification { title: title.into(), body: body.into(), level: infantry_mail::notify::hub::NotificationLevel::Error, ..Default::default() }, "health");
        }));
    }
    let mut units: Vec<Arc<dyn FrameUnit>> = vec![
        Arc::new(projects_unit),
        Arc::new(git_unit),
        Arc::new(worktrees_unit),
        board_side(Arc::new(BoardUnit::with_dispatcher(dispatcher.clone()))),
        Arc::new(UsageUnit::new(usage.clone())),
        board_side(Arc::new(MailUnit::new(mail.clone()))),
        Arc::new(AttentionUnit::new(attention.clone())),
        Arc::new(NotificationsUnit::new(hub.clone())),
        Arc::new(NotifyUnit::new(notify)),
        Arc::new(PromptsUnit::new(prompts.clone(), Some(rules))),
        Arc::new(QuestionsUnit::new(questions.clone(), asker_of)),
        Arc::new(requests_unit),
        Arc::new(tools::ToolsUnit { tools: tools.clone() }),
        Arc::new(crate::run::RunUnit { runs: runs.clone() }),
        Arc::new(config::CheckedSettingsUnit { settings: settings::SettingsUnit { db: db.clone() }, plugins_dir: plugins_dir() }),
        Arc::new(wall_state::WallUnit { settings: settings::SettingsUnit { db: db.clone() }, log: wall_log.clone() }),
        Arc::new(config::ConfigUnit { settings: settings::SettingsUnit { db: db.clone() }, plugins_dir: plugins_dir() }),
        Arc::new(notify_kinds::NotifyKindsUnit { settings: settings::SettingsUnit { db: db.clone() }, gate: env.wake_gate(), kinds: env.notice_kinds() }),
        armory.clone(),
        vault.clone(),
        Arc::new(crate::mcp::McpUnit { registry: mcp.clone() }),
        board_side(Arc::new(crate::pods::PodsUnit { pods: pods.clone() })),
        Arc::new(crate::account::AccountUnit { account: account.clone() }),
        Arc::new(timeline_unit),
        Arc::new(scripts_unit),
    ];
    units.extend(knowledge.units().into_iter().map(board_side));
    if let Some(p) = &plugin_set {
        units.extend(plugins::frame_units(p));
    }
    units.push(Arc::new(crate::boot::BootUnit { boot }));
    let min_disk_db = db.clone();
    units.push(Arc::new(health_unit(daemon, &projects, plugin_host.clone(), hooks.store().clone(), Box::new(move || {
        let v = settings::SettingsUnit { db: min_disk_db.clone() }.app(crate::health::MIN_DISK_SETTING);
        v.and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
    }))));
    units.push(board_side(Arc::new(agent_frames::AgentFrames::new(
        daemon.clone(),
        crate::board::Board::new(state_dir),
        mail.mailbox().clone(),
        dispatcher.clone(),
        projects.store.clone(),
        {
            let p = projects.clone();
            Arc::new(move |id: &str| project_dir(&p, id))
        },
    ))));
    let harness_list = harness_frames::HarnessFrames::new(daemon.clone(), creds.clone());
    let harness_install = harness_install::HarnessInstall::new(state_dir, {
        let h = harness_list.clone();
        Arc::new(move || h.rebuild_now())
    }, {
        // An install that ends is told to every client (no request id): another window or the CLI re-reads the report.
        let b = bus.clone();
        Arc::new(move || {
            b.publish(Envelope::new(infantry_protocol::frames::HARNESS_INSTALL_RESULT, serde_json::json!({ "done": true }).to_string()));
        })
    });
    tools.set_harness_install(harness_install.clone());
    // Ticket cb8e3048: a local start of a harness whose CLI is gone or broken is refused with a pointer to Repair.
    daemon.set_cli_problem({
        let h = Arc::downgrade(&harness_install);
        Arc::new(move |id| h.upgrade().and_then(|h| h.launch_problem(id)))
    });
    units.push(cli_locations::CliLocations::new(db.clone(), harness_install.clone()));
    units.push(harness_install);
    units.push(harness_list);
    units.push(answer_watch::AnswerWatch::new(daemon.clone()));
    units.push(Arc::new(host_frames::HostFrames {
        daemon: daemon.clone(),
        plugins_dir: plugins_dir(),
        registry: agent_registry.clone(),
        questions,
        state_dir: state_dir.to_path_buf(),
        projects: projects.store.clone(),
        bundles: bundles.clone(),
        bundled_dir,
    }));
    for u in units {
        let name = u.name();
        if let Err(e) = registry.register(u) {
            log_line(&format!("unit {name} not registered: {e}"));
        }
    }

    let c = Arc::new(Composed {
        state_dir: state_dir.to_path_buf(),
        db: db.clone(),
        bus: bus.clone(),
        registry,
        daemon: daemon.clone(),
        projects,
        board: board.clone(),
        dispatcher: dispatcher.clone(),
        orchestrator,
        usage: usage.clone(),
        mail: mail.clone(),
        hooks: hooks.clone(),
        tools,
        knowledge: knowledge.clone(),
        plugins: plugin_host.clone(),
        ui_bundles: bundles,
        late,
        prompts: prompts.clone(),
        wake_gate: env.wake_gate(),
        remote_host,
        account: account.clone(),
        hub: hub.clone(),
        milestones: milestones.clone(),
        next_conn: AtomicU64::new(1),
    });
    if let Some(p) = &plugin_set {
        plugins::attach(p, &c);
    }

    // ---- session life -> usage, mail wakes, the done protocol ----------------------------------------------
    daemon.observe(Arc::new(adapters::WorkObserver { dispatcher, usage: usage.clone(), mail: mail.clone(), handle: handle.clone() }));
    daemon.observe(Arc::new(adapters::RunEvents::new(bus.clone())));
    daemon.observe(Arc::new(adapters::RequestOrphans { requests: os_requests.clone() }));
    // OS-ASK-QUEUE-6: inside BattalionOS the OS owns the owner's queue; the request is forwarded there (one pop-up) and the answer
    // is polled back to the asking session. Outside it, or against an OS without `ask.*`, the daemon's own queue is used.
    if let Some(client) = crate::os_app::OsAskClient::from_env(&crate::auth::env) {
        let client = Arc::new(client);
        os_requests.set_host_queue(client.clone());
        // AGENTS-UNBLOCK-1: a harness permission prompt or a blocked question reaches the same pop-up.
        let names = daemon.clone();
        let forwarder = Arc::new(infantry_mail::notify::prompt_forward::PromptForwarder::new(
            prompts.clone(),
            Arc::new(move |s: &str| names.records().into_iter().find(|r| r.id == s).and_then(|r| r.role).unwrap_or_else(|| s.to_string())),
        ));
        forwarder.set_host_queue(client);
        let rq = Arc::downgrade(&os_requests);
        let every = std::time::Duration::from_millis(RequestLimits::default().forward_poll_ms);
        std::thread::spawn(move || {
            while let Some(r) = rq.upgrade() {
                r.poll_forwarded();
                forwarder.poll();
                drop(r);
                std::thread::sleep(every);
            }
        });
    }

    // PARITY-AUDIT-1 #2: `mail.sent` for every mail sent.
    {
        let b = bus.clone();
        mail.on_sent(move |m| {
            b.emit(adapters::MAIL_SENT, adapters::mail_sent_payload(m));
        });
    }

    // ---- RUST-SESS-2: the watchdog (never fails a session) and the done-worker reaper -----------------------
    daemon.start_watchdog(Arc::new(watch::Ports { daemon: daemon.clone(), mail: mail.clone(), attention: attention.clone(), settings: settings::SettingsUnit { db: db.clone() }, prompts: prompts.clone(), bus: bus.clone(), ticket_status: Some({ let b = board.clone(); Arc::new(move |t: &str| b.get(t).ok().map(|t| t.status)) }) }), crate::sessions::WatchConfig::default());
    watch::spawn_reaper(daemon.clone(), c.projects.clone(), board.clone(), settings::SettingsUnit { db: db.clone() }, &bus);

    // ---- MAIL-OWNER-2: the owner's work-block summary and alert mails ---------------------------------------------
    {
        let (b, b2, d, d2, sdb, dir) = (board.clone(), board.clone(), daemon.clone(), daemon.clone(), db.clone(), state_dir.to_path_buf());
        let sdb2 = db.clone();
        let om = infantry_board::owner_mail::OwnerMail::new(infantry_board::owner_mail::Ports {
            mail: mail.clone(),
            settings: Arc::new(move |k: &str| settings::SettingsUnit { db: sdb2.clone() }.app(k)),
            stalled_event: watch::SESSION_STALLED,
            disk_setting: crate::health::MIN_DISK_SETTING,
            tickets: Arc::new(move || b.list(None, None).unwrap_or_default()),
            done_comment: Arc::new(move |id: &str| infantry_board::owner_mail::done_comment(&b2, id)),
            workers: Arc::new(move || {
                d.records()
                    .into_iter()
                    .filter(|r| !adapters::ended(r))
                    .filter_map(|r| Some(infantry_board::owner_mail::WorkerRow { ticket_id: r.ticket_id.clone()?, project_id: r.project_id.clone()? }))
                    .collect()
            }),
            session_seen: Arc::new(move |sid: &str| d2.record(sid).map(|r| (adapters::ended(&r), r.last_event_at.unwrap_or(r.last_heartbeat)))),
            disk: Arc::new(move || {
                let min = settings::SettingsUnit { db: sdb.clone() }.app(crate::health::MIN_DISK_SETTING).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))).unwrap_or(crate::health::DEFAULT_MIN_DISK_MB);
                crate::health::free_disk_mb(&dir).map(|f| (f, min))
            }),
            now: now_ms,
            minute_of_day: adapters::minute_of_day,
        });
        infantry_board::owner_mail::spawn(om, &bus);
    }

    // ---- background: bus -> clients, hooks, timers, usage, mail tick, exec ticker -------------------------
    {
        let mut rx = bus.subscribe();
        let d = daemon.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(e) => d.publish_raw(serde_json::to_string(&e).unwrap_or_default()),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });
    }
    {
        let b = bus.clone();
        tokio::spawn(async move {
            let mut t = tokio::time::interval(Duration::from_millis(CLOCK_TICK_MS));
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                t.tick().await;
                b.emit(CLOCK_TICK, serde_json::json!({ "at": now_ms() }));
            }
        });
    }
    {
        // STATUS-LINE-1: the footer's RAM / agents CPU line; the interval is re-read each tick (0 = off, checked every 5 s).
        let (r, st) = (runs.clone(), settings::SettingsUnit { db: db.clone() });
        tokio::spawn(async move {
            let mut cpu = crate::run::host_stats::CpuSampler::default();
            loop {
                let secs = st.app(crate::run::host_stats::INTERVAL_SETTING).and_then(|v| v.as_u64()).unwrap_or(crate::run::host_stats::INTERVAL_DEFAULT_SECS);
                tokio::time::sleep(Duration::from_secs(if secs == 0 { 5 } else { secs.min(3600) })).await;
                // ROGUE-PROC-1: the rogue age limit and the opt-in auto-reap (both 0 = off, the default).
                let (after, auto) = (st.app("limits.processes.rogueAfterMinutes").and_then(|v| v.as_u64()).unwrap_or(0), st.app("limits.processes.autoReapMinutes").and_then(|v| v.as_u64()).unwrap_or(0));
                let r2 = r.clone();
                let _ = tokio::task::spawn_blocking(move || r2.auto_tick(after, auto)).await;
                if secs > 0 {
                    let r = r.clone();
                    cpu = tokio::task::spawn_blocking(move || {
                        r.publish_host_stats(&mut cpu);
                        cpu
                    })
                    .await
                    .unwrap_or_default();
                }
            }
        });
    }
    hooks.attach(&bus);
    hooks.spawn_timers(Arc::new(|| TIMER_MIN_SECS));
    exec.spawn_ticker();
    usage.start_background(bus.clone());
    {
        let m = mail.clone();
        tokio::spawn(async move {
            let mut t = tokio::time::interval(Duration::from_millis(MAIL_TICK_MS));
            loop {
                t.tick().await;
                let m = m.clone();
                let _ = tokio::task::spawn_blocking(move || m.tick()).await;
            }
        });
    }
    let frames = c.registry.frame_table().len();
    log_line(&format!(
        "composed {} units ({frames} frame types){}",
        c.registry.units().len(),
        plugin_host.as_ref().map(|h| format!(", plugins: {}", h.loaded().iter().map(|p| p.id.clone()).collect::<Vec<_>>().join(", "))).unwrap_or_default()
    ));
    daemon.set_units(c.clone());
    Ok(c)
}

/// The `health` frame over this composition: plugin statuses, hooks, harnesses and a call's session or project paths.
/// PARITY-AUDIT-1 #15: the notice a milestone ticket posts when it enters done.
pub(crate) fn milestone_notice(ticket_id: &str, project_id: Option<&str>) -> infantry_mail::notify::hub::Notification {
    infantry_mail::notify::hub::Notification {
        title: "Milestone reached".into(),
        body: format!("{ticket_id} is done"),
        level: infantry_mail::notify::hub::NotificationLevel::Success,
        dedupe_key: Some(format!("milestone:{ticket_id}")),
        ticket_id: Some(ticket_id.into()),
        project_id: project_id.map(str::to_string),
        ..Default::default()
    }
}

/// BOARD-CHECKOUT-1: the owner notice of a fired checkout (`board.checkout` payload).
pub(crate) fn checkout_notice(p: &serde_json::Value) -> infantry_mail::notify::hub::Notification {
    let id = p["ticketId"].as_str().unwrap_or_default();
    let done = p["doneSince"].as_u64().unwrap_or(0);
    infantry_mail::notify::hub::Notification {
        title: format!("Checkpoint reached: {}", p["title"].as_str().unwrap_or(id)),
        body: format!("{done} ticket{} done since the previous checkpoint", if done == 1 { "" } else { "s" }),
        level: infantry_mail::notify::hub::NotificationLevel::Success,
        dedupe_key: Some(format!("checkout:{id}")),
        ticket_id: Some(id.into()),
        project_id: p["projectId"].as_str().map(str::to_string),
        ..Default::default()
    }
}

fn health_unit(
    daemon: &Arc<Daemon>,
    projects: &Arc<Projects>,
    plugins: Option<Arc<infantry_plugin_host::PluginHost>>,
    hook_store: Arc<HookStore>,
    min_disk_mb: Box<dyn Fn() -> Option<u64> + Send + Sync>,
) -> crate::health::HealthUnit {
    use crate::health::{current_branch, HealthSources, HealthUnit};
    let hook_projects = projects.clone();
    let d = daemon.clone();
    let paths_d = daemon.clone();
    let paths_p = projects.clone();
    HealthUnit {
        health: daemon.health.clone(),
        sources: HealthSources {
            build: crate::server::BUILD.into(),
            plugins: Box::new(move || plugins.as_ref().map(|h| h.statuses()).unwrap_or_default()),
            hooks: Box::new(move || {
                let mut ids = std::collections::BTreeSet::new();
                for p in hook_projects.store.list() {
                    ids.extend(hook_store.list(&p.id).into_iter().map(|h| h.id));
                }
                Some(ids.len())
            }),
            min_disk_mb,
            harnesses: Box::new(move || d.providers()),
            paths: Box::new(move |session, project| {
                let dir = |p: &Path| Some(p.to_string_lossy().into_owned());
                if let Some(r) = session.and_then(|s| paths_d.record(s)) {
                    let project = r.project_id.as_deref().and_then(|p| project_dir(&paths_p, p)).unwrap_or_else(|| PathBuf::from(&r.working_dir));
                    let wt = r.worktree_path.clone().filter(|w| !w.trim().is_empty());
                    let branch = r.worktree_branch.clone().or_else(|| current_branch(Path::new(wt.as_deref().unwrap_or(&r.working_dir))));
                    return (dir(&project), wt, branch);
                }
                match project.and_then(|p| project_dir(&paths_p, p)) {
                    Some(p) => (dir(&p), None, current_branch(&p)),
                    None => (None, None, None),
                }
            }),
        },
    }
}

impl Composed {
    /// One notice to the owner (an info toast and a row in the notifications), from `source`.
    pub fn notice(&self, title: &str, body: &str, source: &str) {
        self.hub.post(infantry_mail::notify::hub::Notification { title: title.into(), body: body.into(), ..Default::default() }, source);
    }

    /// The unit that owns `env`'s frame: the registry's, else the one of a plugin installed after start.
    fn serve(&self, env: &Envelope, ctx: &FrameCtx) -> Option<Result<Vec<Envelope>, Refusal>> {
        self.registry.dispatch(env, ctx).or_else(|| self.late.owner(&env.r#type).map(|u| u.handle(env, ctx)))
    }

    /// Dispatches `env` through the registry as one client (`owner`); the replies encoded, a refusal as an `error`.
    pub fn dispatch(&self, env: &Envelope, conn_id: u64, owner: bool) -> Option<Vec<String>> {
        let ctx = FrameCtx { conn_id, owner, bus: self.bus.clone() };
        let r = self.serve(env, &ctx)?;
        Some(match r {
            Ok(out) => out.iter().map(|e| serde_json::to_string(e).unwrap_or_default()).collect(),
            Err(refusal) => {
                let mut e = Envelope::new(wire::ERROR, refusal.0);
                e.request_id = env.request_id.clone();
                e.session_id = env.session_id.clone();
                vec![serde_json::to_string(&e).unwrap_or_default()]
            }
        })
    }

    /// The same, as envelopes (for in-process callers: plugins, tools).
    pub fn request(&self, env: &Envelope, owner: bool) -> Result<Vec<Envelope>, String> {
        let ctx = FrameCtx { conn_id: 0, owner, bus: self.bus.clone() };
        match self.serve(env, &ctx) {
            Some(r) => r.map_err(|e| e.0),
            None => Err(format!("{} refused: no unit serves this frame", env.r#type)),
        }
    }
}

impl FrameUnits for Composed {
    fn owns(&self, ty: &str) -> bool {
        self.registry.owner(ty).is_some() || self.late.owner(ty).is_some()
    }

    fn frame_provider(&self, ty: &str) -> Option<String> {
        host_frames::frame_provider(&plugins_dir(), ty)
    }

    fn setting(&self, key: &str) -> Option<serde_json::Value> {
        settings::SettingsUnit { db: self.db.clone() }.app(key)
    }

    fn handle(&self, env: Envelope, owner: bool) -> Vec<String> {
        let id = self.next_conn.fetch_add(1, Ordering::Relaxed);
        self.dispatch(&env, id, owner).unwrap_or_default()
    }

    /// The other units' connection burst: the worktree list (the sessions unit sends ready/policy/sessions), then
    /// every open prompt card.
    fn hello(&self) -> Vec<String> {
        let mut out = self.dispatch(&Envelope::new(wire::WORKTREES, ""), 0, true).unwrap_or_default();
        for p in self.prompts.snapshot() {
            let mut e = Envelope::new(infantry_protocol::frames::PROMPT_REQUEST, serde_json::to_string(&p).unwrap_or_default());
            e.session_id = Some(p.session_id.clone());
            out.push(serde_json::to_string(&e).unwrap_or_default());
        }
        out
    }

    fn route(&self, method: &str, path: &str) -> Option<bool> {
        self.plugins.as_ref()?.route_owner(method, path).map(|(_, public)| public)
    }

    fn serve_route(&self, c: crate::sessions::RouteCall) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let Some((p, _)) = self.plugins.as_ref().and_then(|h| h.route_owner(&c.method, &c.path)) else { return (404, Vec::new(), b"no such route".to_vec()) };
        let req = infantry_plugin_host::RouteRequest { method: c.method, path: c.path, query: c.query, headers: c.headers, body: c.body };
        match p.handle_route(&req) {
            Ok(r) => (r.status, r.headers, r.body),
            Err(e) => (500, vec![("Content-Type".into(), "text/plain".into())], e.message().as_bytes().to_vec()),
        }
    }

    fn http(&self) -> Option<axum::Router> {
        Some(
            infantry_mail::mail::http::routes(self.mail.clone())
                .merge(infantry_knowledge::avatars::router(self.knowledge.avatars.clone()))
                .merge(ui_bundles::router(self.ui_bundles.clone())),
        )
    }
}

/// Writes a hidden request field into the keystore (`value` field of the named entry). Never logs the value.
struct KeystoreSink(Arc<infantry_vault::keystore::Keystore>);
impl SecretSink for KeystoreSink {
    fn store(&self, name: &str, project: Option<&str>, value: &str) -> Result<(), String> {
        self.0.set_field(name, infantry_vault::keystore::VALUE_FIELD, value, project).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod checkout_notice_tests {
    use super::checkout_notice;
    use infantry_mail::notify::hub::NotificationLevel;
    use serde_json::json;

    // BOARD-CHECKOUT-2: a fired checkout (the `board.checkout` payload the board emits) becomes the owner notice
    // "Checkpoint reached: <title>" carrying the done-since count.
    #[test]
    fn fired_checkout_posts_the_reached_notice_with_the_done_since_count() {
        let p = json!({ "ticketId": "ticket-c1", "projectId": "project-1", "title": "Ship 0.9", "doneSince": 3, "trigger": "done" });
        let n = checkout_notice(&p);
        assert_eq!(n.title, "Checkpoint reached: Ship 0.9");
        assert_eq!(n.body, "3 tickets done since the previous checkpoint");
        assert_eq!(n.level, NotificationLevel::Success);
        assert_eq!(n.ticket_id.as_deref(), Some("ticket-c1"));
        assert_eq!(n.project_id.as_deref(), Some("project-1"));
        assert_eq!(n.dedupe_key.as_deref(), Some("checkout:ticket-c1"));
    }

    #[test]
    fn one_done_reads_singular_and_a_missing_title_falls_back_to_the_id() {
        let n = checkout_notice(&json!({ "ticketId": "ticket-c2", "doneSince": 1 }));
        assert_eq!(n.title, "Checkpoint reached: ticket-c2");
        assert_eq!(n.body, "1 ticket done since the previous checkpoint");
        assert_eq!(n.project_id, None);
    }
}

#[cfg(test)]
mod saved_secret_use_tests {
    use super::KeystoreSink;
    use infantry_mail::notify::questions::{Asker, QuestionHost};
    use infantry_mail::notify::requests::{Field, OsRequests, RequestLimits, RequestPost};
    use infantry_vault::keystore::Keystore;
    use infantry_vault::limits::Limits;
    use infantry_vault::template::RunSecrets;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Mail(Mutex<Vec<String>>);
    impl QuestionHost for Mail {
        fn notify(&self, _s: &str, subject: &str, body: &str, _t: &str) -> bool {
            self.0.lock().unwrap().push(format!("{subject}\n{body}"));
            true
        }
        fn session_exists(&self, _s: &str) -> bool {
            true
        }
    }

    // AGENTS-UNBLOCK-1 step 1: a hidden value the owner saves in the pop-up reaches a run's environment under the reference the
    // asker was given, and appears nowhere the agent can read (its mail, the stored request).
    #[test]
    fn a_hidden_value_saved_through_a_request_reaches_a_run_without_the_agent_seeing_it() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Arc::new(Keystore::with(dir.path(), Arc::new(|_| None), None, Limits::default()));
        let db = Arc::new(infantry_core::db::Db::open(dir.path().join("r.db")).unwrap());
        let mail = Arc::new(Mail::default());
        let t = Arc::new(AtomicI64::new(1));
        let rs = OsRequests::new(db, mail.clone(), Arc::new(KeystoreSink(keys.clone())), RequestLimits::default(), Arc::new(move || t.fetch_add(1, Ordering::SeqCst))).unwrap();
        let asker = Asker { session_id: "s1".into(), ..Default::default() };
        let post = RequestPost {
            title: "Need the deploy token".into(),
            body: String::new(),
            fields: vec![Field { name: "token".into(), label: "Token".into(), kind: "hidden".into(), ..Default::default() }],
        };
        let r = rs.post(&asker, &post).unwrap();
        let throwaway = "throwaway-value-7f3a91";
        let mut values = BTreeMap::new();
        values.insert("token".to_string(), serde_json::json!(throwaway));
        let answered = rs.answer(&r.id, &values, "owner").unwrap();
        let reference = answered.refs.get("token").cloned().expect("the asker gets a reference");
        let entry = reference.strip_prefix("secret:").unwrap();

        let seen_by_agent = format!("{}{}", serde_json::to_string(&answered).unwrap(), mail.0.lock().unwrap().join("\n"));
        assert!(!seen_by_agent.contains(throwaway), "the agent saw the value");

        let secrets = RunSecrets::new(keys, Arc::new(|_| false));
        let fields = secrets.fields(entry, None).unwrap().expect("the reference names a stored secret");
        assert_eq!(fields.get("value").map(String::as_str), Some(throwaway));
    }
}
