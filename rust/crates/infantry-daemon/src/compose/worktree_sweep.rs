// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! A done ticket's worktree is removed once its branch is merged (setting `worktrees.removeAfterMerge`, default on),
//! and `worktrees_stale` reports every ticket worktree without touching one.
//!
//! The merge itself is made by the done protocol after the ticket moves to done, so removal is a periodic sweep
//! (`worktrees.sweepSeconds`), not a step of the move. A worktree with uncommitted changes, an unmerged branch or a
//! live session in it is skipped and the ticket gets one note saying why. The branch is kept. Nothing is forced.
use super::settings::SettingsUnit;
use crate::sessions::Daemon;
use infantry_board::Board as TicketBoard;
use infantry_orchestrator_api::{CommentAdd, CommentAuthor};
use infantry_projects::stale::{self, Removal, StaleEntry};
use infantry_projects::{paths, Projects};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const REMOVE_AFTER_MERGE: &str = "worktrees.removeAfterMerge";
pub const REMOVE_BUILD_DIRS: &str = "worktrees.removeBuildDirs";
pub const SWEEP_SECONDS: &str = "worktrees.sweepSeconds";
/// Default gap between sweeps; a setting, so the owner can slow it.
pub const DEFAULT_SWEEP_SECONDS: u64 = 300;
/// A sweep never removes more than this many worktrees at once (`worktrees.sweepBatch`), so a backlog drains slowly.
pub const SWEEP_BATCH: &str = "worktrees.sweepBatch";
pub const DEFAULT_SWEEP_BATCH: usize = 5;
/// Gap between build-output sweeps (`worktrees.buildSweepSeconds`): a finished ticket's `target` folders go within this.
pub const BUILD_SWEEP_SECONDS: &str = "worktrees.buildSweepSeconds";
pub const DEFAULT_BUILD_SWEEP_SECONDS: u64 = 20;
/// WT-CLEAN-1, opt-in (default off): a worktree whose every commit is pushed to a remote counts as safe to remove
/// even when its branch is not merged. The branch is kept either way.
pub const REMOVE_WHEN_PUSHED: &str = "worktrees.removeWhenPushed";
/// A plain session's worktree branch (no ticket): `WorktreeManager` names them `infantry/<slug>-<tag>`.
const SESSION_BRANCH: &str = "infantry/";

/// One worktree in a cleanup answer.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupRow {
    pub path: String,
    pub branch: Option<String>,
    pub ticket_id: Option<String>,
    /// removed | buildRemoved | skipped
    pub action: String,
    pub bytes: u64,
    pub reason: Option<String>,
}

/// What a one-shot cleanup did (or, dry run, would do).
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupReport {
    pub dry_run: bool,
    pub freed_bytes: u64,
    pub removed: usize,
    pub build_cleaned: usize,
    pub skipped: usize,
    pub rows: Vec<CleanupRow>,
}

pub struct WorktreeSweep {
    pub board: Arc<TicketBoard>,
    pub projects: Arc<Projects>,
    pub daemon: Arc<Daemon>,
    pub settings: SettingsUnit,
    pub repo: Option<PathBuf>,
    /// Session worktrees and stuck build folders already reported (once per daemon run, not per sweep).
    told: Mutex<HashSet<String>>,
}

fn flag(v: Option<Value>, default: bool) -> bool {
    match v {
        Some(Value::Bool(b)) => b,
        Some(Value::String(s)) => !matches!(s.trim().to_lowercase().as_str(), "false" | "off" | "0" | "no"),
        _ => default,
    }
}

fn number(v: Option<Value>) -> Option<u64> {
    v.and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
}

impl WorktreeSweep {
    pub fn new(board: Arc<TicketBoard>, projects: Arc<Projects>, daemon: Arc<Daemon>, settings: SettingsUnit, repo: Option<PathBuf>) -> Self {
        WorktreeSweep { board, projects, daemon, settings, repo, told: Mutex::new(HashSet::new()) }
    }

    pub fn enabled(&self) -> bool {
        flag(self.settings.app(REMOVE_AFTER_MERGE), true)
    }

    pub fn interval(&self) -> Duration {
        Duration::from_secs(number(self.settings.app(SWEEP_SECONDS)).filter(|n| *n > 0).unwrap_or(DEFAULT_SWEEP_SECONDS))
    }

    /// `worktrees.removeBuildDirs` (default on): a done ticket's `rust/target` etc. are deleted by the sweep.
    fn removes_build_dirs(&self) -> bool {
        flag(self.settings.app(REMOVE_BUILD_DIRS), true)
    }

    fn pushed_is_safe(&self) -> bool {
        flag(self.settings.app(REMOVE_WHEN_PUSHED), false)
    }

    /// The base `t`'s branch merges into: its epic's base, else its project's, else the repository's.
    fn base_for(&self, t: &infantry_orchestrator_api::Ticket, repo_base: &str) -> String {
        let epic = t.epic_id.as_deref().and_then(|e| self.board.epic_base_branch(e));
        let project = t.project_id.as_deref().and_then(|p| self.projects.store.base_branch_of(p));
        stale::ticket_base(epic, project.or_else(|| Some(repo_base.to_string())))
    }

    fn batch(&self) -> usize {
        number(self.settings.app(SWEEP_BATCH)).filter(|n| *n > 0).map(|n| n as usize).unwrap_or(DEFAULT_SWEEP_BATCH)
    }

    /// The repositories to look in, each with the base branch tickets merge into.
    fn roots(&self) -> Vec<(PathBuf, String)> {
        let mut out: Vec<(PathBuf, String)> = Vec::new();
        let mut add = |dir: &Path, base: Option<String>| {
            if self.projects.branches.common_dir(dir).is_none() {
                return;
            }
            let root = self.projects.branches.main_root(dir);
            if !out.iter().any(|(r, _)| paths::contains(r, &root) && paths::contains(&root, r)) {
                out.push((root, base.unwrap_or_else(|| "HEAD".into())));
            }
        };
        for p in self.projects.store.list() {
            let d = p.directory.trim().to_string();
            if !d.is_empty() {
                add(Path::new(&d), self.projects.store.base_branch_of(&p.id));
            }
        }
        if let Some(r) = &self.repo {
            add(r, None);
        }
        out
    }

    /// Folders where a live session works (a session that has not exited).
    fn live_dirs(&self) -> Vec<PathBuf> {
        self.daemon
            .records()
            .iter()
            .filter(|r| !matches!(r.state, infantry_protocol::session::SessionState::Exited | infantry_protocol::session::SessionState::Failed | infantry_protocol::session::SessionState::Orphaned))
            .flat_map(|r| [r.worktree_path.clone(), Some(r.working_dir.clone())])
            .flatten()
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from)
            .collect()
    }

    /// Every ticket worktree with its ticket, status, merged, dirty, live and size. Read-only.
    pub fn report(&self, with_size: bool) -> Vec<StaleEntry> {
        let tickets = self.tickets_by_branch();
        let live = self.live_dirs();
        let mut all = Vec::new();
        for (root, repo_base) in self.roots() {
            for l in stale::list(&self.projects.git, &root) {
                let t = l.branch.as_ref().and_then(|b| tickets.get(b));
                let base = t.map(|t| self.base_for(t, &repo_base)).unwrap_or_else(|| repo_base.clone());
                let mut e = stale::inspect(&self.projects.git, &root, &base, &l, with_size);
                if let Some(t) = t {
                    e.ticket_id = Some(t.id.clone());
                    e.ticket_status = Some(t.status.clone());
                }
                e.live = live.iter().any(|d| paths::contains(&l.path, d));
                all.push(e);
            }
        }
        all
    }

    fn tickets_by_branch(&self) -> HashMap<String, infantry_orchestrator_api::Ticket> {
        self.board.list(None, None).unwrap_or_default().into_iter().filter_map(|t| t.work_branch().map(|b| (b.to_string(), t.clone()))).collect()
    }

    fn note(&self, ticket_id: &str, body: &str) {
        let _ = self.board.comment_add(CommentAdd { ticket_id: ticket_id.into(), body: body.into(), kind: Some("note".into()), state: None, author: CommentAuthor::daemon(), wake_kind: None, wake_key: None });
    }

    /// One pass: remove (at most a batch of) done tickets' merged worktrees. Returns how many were removed.
    pub fn sweep(&self) -> usize {
        let tickets: Vec<_> = self.board.list(None, None).unwrap_or_default().into_iter().filter(|t| t.status == "done" && t.work_branch().is_some()).collect();
        let live = self.live_dirs();
        let (mut removed, batch, enabled, clean_builds, pushed_ok) = (0usize, self.batch(), self.enabled(), self.removes_build_dirs(), self.pushed_is_safe());
        for (root, repo_base) in self.roots() {
            let listed = stale::list(&self.projects.git, &root);
            // A plain session's worktree (no ticket) once no live session works in it: the same rules.
            for l in listed.iter().filter(|l| l.branch.as_deref().is_some_and(|b| b.starts_with(SESSION_BRANCH))) {
                let branch = l.branch.as_deref().unwrap_or_default();
                if live.iter().any(|d| paths::contains(&l.path, d)) || !stale::is_managed(&root, &l.path) {
                    continue;
                }
                if clean_builds {
                    let r = stale::remove_build_dirs(&l.path);
                    if r.freed > 0 {
                        infantry_core::ilog!(info, "[infantry] build output removed from ended session worktree {} ({} MB freed)", l.path.display(), r.freed / (1024 * 1024));
                    }
                }
                if !enabled || removed >= batch {
                    continue;
                }
                match stale::remove_if_safe(&self.projects.git, &root, &l.path, branch, &repo_base, false, pushed_ok) {
                    Removal::Removed => {
                        removed += 1;
                        infantry_core::ilog!(info, "[infantry] ended session worktree removed: {} (branch '{branch}' kept)", l.path.display());
                    }
                    Removal::Skipped(why) => {
                        if self.told.lock().unwrap_or_else(|e| e.into_inner()).insert(format!("session:{}", l.path.display())) {
                            infantry_core::ilog!(info, "[infantry] ended session worktree {} kept: {why}", l.path.display());
                        }
                    }
                }
            }
            for t in &tickets {
                let base = self.base_for(t, &repo_base);
                let Some(branch) = t.work_branch() else { continue };
                let Some(l) = listed.iter().find(|l| l.branch.as_deref() == Some(branch)) else { continue };
                let is_live = live.iter().any(|d| paths::contains(&l.path, d));
                // A done ticket's build output is freed even when the worktree is kept.
                if clean_builds && !is_live {
                    self.clean_one(&t.id, &l.path);
                }
                if !enabled {
                    continue;
                }
                if removed >= batch {
                    return removed;
                }
                match stale::remove_if_safe(&self.projects.git, &root, &l.path, branch, &base, is_live, pushed_ok) {
                    Removal::Removed => {
                        removed += 1;
                        self.note(&t.id, &format!("[AUTOMATIC] worktree removed after the merge: {} (branch '{branch}' kept)", l.path.display()));
                    }
                    Removal::Skipped(why) => {
                        // An unmerged branch is the normal wait before the merge; only a real blocker is told, once.
                        // SWEEP-NOISE-1: once per worktree for good (the ticket's stored note is the record), whatever
                        // the reason now is; an unreadable store says nothing rather than repeat itself.
                        let told = format!("[AUTOMATIC] worktree {} was NOT removed after the merge", l.path.display());
                        if !why.contains("not merged") && matches!(self.board.daemon_told(&t.id, &told), Ok(false)) {
                            self.note(&t.id, &format!("{told}: {why}"));
                        }
                    }
                }
            }
        }
        removed
    }

    /// Delete one worktree's build output; a folder that stays locked is logged loudly and noted on the ticket (once).
    fn clean_one(&self, ticket_id: &str, path: &Path) {
        let r = stale::remove_build_dirs(path);
        if r.freed > 0 {
            infantry_core::ilog!(info, "[infantry] build output removed from {} ({} MB freed, ticket {ticket_id})", path.display(), r.freed / (1024 * 1024));
            self.note(ticket_id, &format!("[AUTOMATIC] build output removed from {} ({} MB freed)", path.display(), r.freed / (1024 * 1024)));
        }
        for (dir, why) in &r.failed {
            infantry_core::ilog!(warn, "[infantry] WARNING: could not delete build folder {} after {} tries: {why} (ticket {ticket_id}); disk space is NOT freed", dir.display(), stale::REMOVE_TRIES);
            if self.told.lock().unwrap_or_else(|e| e.into_inner()).insert(format!("build:{}", dir.display())) {
                self.note(ticket_id, &format!("[AUTOMATIC] WARNING: build folder {} could not be deleted ({why}); something holds a file open. Close it and the next sweep deletes it.", dir.display()));
            }
        }
    }

    /// Delete build output of every worktree whose ticket is done, or whose ticket is gone from the board (removed
    /// without a merge). Cheap when nothing is there. Runs at daemon start and every `worktrees.buildSweepSeconds`.
    pub fn sweep_builds(&self) -> u64 {
        if !self.removes_build_dirs() {
            return 0;
        }
        let tickets = self.board.list(None, None).unwrap_or_default();
        let by_branch: HashMap<String, (String, String)> = tickets.iter().filter_map(|t| t.work_branch().map(|b| (b.to_string(), (t.id.clone(), t.status.clone())))).collect();
        let live = self.live_dirs();
        let mut freed = 0u64;
        for (root, _) in self.roots() {
            for l in stale::list(&self.projects.git, &root) {
                let Some(branch) = l.branch.as_deref() else { continue };
                if live.iter().any(|d| paths::contains(&l.path, d)) {
                    continue;
                }
                let id = match by_branch.get(branch) {
                    Some((id, status)) if status == "done" => id.clone(),
                    Some(_) => continue,
                    // A ticket branch with no ticket on the board: the ticket was removed.
                    None if branch.starts_with("ticket/") => branch.trim_start_matches("ticket/").chars().take(8).collect::<String>(),
                    None => continue,
                };
                let before = stale::BUILD_DIRS.iter().any(|d| l.path.join(d).is_dir());
                if before {
                    if by_branch.contains_key(branch) {
                        self.clean_one(&id, &l.path);
                    } else {
                        let r = stale::remove_build_dirs(&l.path);
                        freed += r.freed;
                        infantry_core::ilog!(info, "[infantry] build output removed from {} of removed ticket {id} ({} MB freed)", l.path.display(), r.freed / (1024 * 1024));
                        for (dir, why) in &r.failed {
                            infantry_core::ilog!(warn, "[infantry] WARNING: could not delete build folder {} after {} tries: {why}", dir.display(), stale::REMOVE_TRIES);
                        }
                    }
                }
            }
        }
        freed
    }

    /// WT-CLEAN-1: the one-shot "Clean up worktrees". The same rules as the sweeps, now, on every worktree (no
    /// batch): a worktree whose ticket is done, whose ticket is gone, or whose plain session ended is removed when
    /// `worktrees.removeAfterMerge` is on and it is safe (`stale::unsafe_reason`); otherwise its build output is
    /// deleted when `worktrees.removeBuildDirs` is on. A live session's worktree, an open ticket's and any path outside
    /// `<repo>/.worktrees` are never touched. `dry_run` deletes nothing and reports what it would free.
    pub fn cleanup(&self, dry_run: bool) -> CleanupReport {
        let tickets = self.tickets_by_branch();
        let live = self.live_dirs();
        let (enabled, clean_builds, pushed_ok) = (self.enabled(), self.removes_build_dirs(), self.pushed_is_safe());
        let mut rep = CleanupReport { dry_run, ..Default::default() };
        for (root, repo_base) in self.roots() {
            for l in stale::list(&self.projects.git, &root) {
                let t = l.branch.as_ref().and_then(|b| tickets.get(b));
                let branch = l.branch.clone().unwrap_or_default();
                let mut row = CleanupRow { path: l.path.to_string_lossy().into_owned(), branch: l.branch.clone(), ticket_id: t.map(|t| t.id.clone()), action: "skipped".into(), bytes: 0, reason: None };
                let why_not = if !stale::is_managed(&root, &l.path) {
                    Some(format!("outside {}", root.join(stale::WORKTREE_DIR).display()))
                } else if live.iter().any(|d| paths::contains(&l.path, d)) {
                    Some("a live session works in it".to_string())
                } else if branch.is_empty() {
                    Some("detached HEAD (no branch to keep)".to_string())
                } else {
                    match t {
                        Some(t) if t.status != "done" => Some(format!("ticket {} is {}", t.id, t.status)),
                        None if !branch.starts_with("ticket/") && !branch.starts_with(SESSION_BRANCH) => Some(format!("branch '{branch}' is not a ticket or session branch")),
                        _ => None,
                    }
                };
                if let Some(why) = why_not {
                    row.reason = Some(why);
                    rep.skipped += 1;
                    rep.rows.push(row);
                    continue;
                }
                let base = t.map(|t| self.base_for(t, &repo_base)).unwrap_or_else(|| repo_base.clone());
                let mut unsafe_why = if enabled { stale::unsafe_reason(&self.projects.git, &root, &l.path, &branch, &base, false, pushed_ok) } else { Some(format!("{REMOVE_AFTER_MERGE} is off")) };
                if unsafe_why.is_none() {
                    let size = stale::dir_size(&l.path);
                    let outcome = if dry_run { Removal::Removed } else { stale::remove_if_safe(&self.projects.git, &root, &l.path, &branch, &base, false, pushed_ok) };
                    match outcome {
                        Removal::Removed => {
                            row.action = "removed".into();
                            row.bytes = size;
                            rep.removed += 1;
                            rep.freed_bytes += size;
                            if let (false, Some(t)) = (dry_run, t) {
                                self.note(&t.id, &format!("[AUTOMATIC] worktree removed by cleanup: {} (branch '{branch}' kept)", l.path.display()));
                            }
                            rep.rows.push(row);
                            continue;
                        }
                        Removal::Skipped(why) => unsafe_why = Some(why),
                    }
                }
                row.reason = unsafe_why;
                if clean_builds {
                    let bytes = if dry_run {
                        stale::BUILD_DIRS.iter().map(|d| l.path.join(d)).filter(|d| d.is_dir()).map(|d| stale::dir_size(&d)).sum()
                    } else {
                        stale::remove_build_dirs(&l.path).freed
                    };
                    if bytes > 0 {
                        row.action = "buildRemoved".into();
                        row.bytes = bytes;
                        rep.build_cleaned += 1;
                        rep.freed_bytes += bytes;
                        rep.rows.push(row);
                        continue;
                    }
                }
                rep.skipped += 1;
                rep.rows.push(row);
            }
        }
        infantry_core::ilog!(
            info,
            "[infantry] worktree cleanup{}: {} removed, {} build output cleaned, {} skipped, {} MB freed",
            if dry_run { " (dry run)" } else { "" },
            rep.removed,
            rep.build_cleaned,
            rep.skipped,
            rep.freed_bytes / (1024 * 1024)
        );
        rep
    }

    pub fn cleanup_json(&self, dry_run: bool) -> String {
        serde_json::to_string(&self.cleanup(dry_run)).unwrap_or_else(|_| "{}".into())
    }

    /// Run the sweeps for the daemon's life (blocking threads: they run git): build output at start and every
    /// `worktrees.buildSweepSeconds`, whole worktrees on `worktrees.sweepSeconds`.
    pub fn spawn(self: Arc<Self>) {
        let b = self.clone();
        std::thread::spawn(move || loop {
            b.sweep_builds();
            let secs = number(b.settings.app(BUILD_SWEEP_SECONDS)).filter(|n| *n > 0).unwrap_or(DEFAULT_BUILD_SWEEP_SECONDS);
            std::thread::sleep(Duration::from_secs(secs));
        });
        std::thread::spawn(move || loop {
            std::thread::sleep(self.interval());
            self.sweep();
        });
    }
}

impl WorktreeSweep {
    /// The `worktrees` frame's `stale` answer: the report as a JSON array, largest first.
    pub fn report_json(&self) -> String {
        let mut rows = self.report(true);
        rows.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
        serde_json::to_string(&rows).unwrap_or_else(|_| "[]".into())
    }
}

/// PIPE-CLOSE-1: the board's one-call close asks to release one ticket's worktree: removed only when its branch is
/// merged into the project's base branch and it is clean. `dry_run` only checks. Ok(None) = no such worktree,
/// Err(why) = kept. The same rules as the sweep's `remove_if_merged`; nothing is forced.
pub fn release_ticket_worktree(projects: &Projects, repo: &Path, req: &infantry_orchestrator_api::WorkspaceRelease) -> Result<Option<String>, String> {
    let root = projects.branches.main_root(repo);
    let base = req
        .base
        .clone()
        .filter(|b| !b.trim().is_empty())
        .or_else(|| req.project_id.as_deref().and_then(|p| projects.store.base_branch_of(p)))
        .unwrap_or_else(|| "HEAD".into());
    let git = &projects.git;
    let Some(l) = stale::list(git, &root).into_iter().find(|l| l.branch.as_deref() == Some(req.branch.as_str())) else { return Ok(None) };
    let shown = l.path.to_string_lossy().into_owned();
    if req.dry_run {
        if !stale::is_merged(git, &root, &req.branch, &base) {
            return Err(format!("branch '{}' is not merged into '{base}'", req.branch));
        }
        if l.path.join(".git").exists() && stale::is_dirty(git, &l.path) {
            return Err(format!("{shown} has uncommitted changes"));
        }
        return Ok(Some(shown));
    }
    match stale::remove_if_merged(git, &root, &l.path, &req.branch, &base, false) {
        Removal::Removed => Ok(Some(shown)),
        Removal::Skipped(why) => Err(why),
    }
}

#[cfg(test)]
mod told_once_tests {
    use super::*;
    use crate::harness::stub::Stub;
    use crate::sessions::{Config, Daemon};
    use infantry_orchestrator_api::dto::{CommentQuery, TicketMove, TicketSave};

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(ok.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&ok.stderr));
    }

    /// SWEEP-NOISE-1: a new sweep (a daemon restart) does not repeat the "NOT removed" note, also with the comment
    /// dedupe window off, so the stored note is what remembers it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_kept_worktree_is_noted_once_across_restarts() {
        let dir = std::env::temp_dir().join(format!("infantry-sweep-once-{}", uuid::Uuid::new_v4()));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "base"]);
        git(&repo, &["worktree", "add", "-q", ".worktrees/t1", "-b", "ticket/t1"]);
        std::fs::write(repo.join(".worktrees/t1/unsaved.txt"), "x").unwrap();

        let state = dir.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let daemon = Daemon::new(Arc::new(Stub::default()), Config::new(state.clone(), state.clone())).unwrap();
        let c = crate::compose::build(&daemon, &state).unwrap();
        c.db.write(|db| db.execute("INSERT INTO settings(key, value, updated_at) VALUES ('board.comments.dedupeHours', '0', 1)", [])).unwrap();
        c.board.save(TicketSave { title: Some("kept".into()), worktree_branch: Some("ticket/t1".into()), ..Default::default() }, &|_| {}).unwrap();
        let id = c.board.list(None, None).unwrap()[0].id.clone();
        c.board.move_lane(TicketMove { id: id.clone(), status: Some("done".into()), position: None, wont_fix: None }, &|_| {}).unwrap();

        for _restart in 0..3 {
            let sweep = WorktreeSweep::new(c.board.clone(), c.projects.clone(), daemon.clone(), SettingsUnit { db: c.db.clone() }, Some(repo.clone()));
            sweep.sweep();
            sweep.sweep();
        }

        let all = c.board.comments(CommentQuery { ticket_id: id, which: Some("all".into()), ..Default::default() }).unwrap();
        let kept: Vec<_> = all.iter().filter(|m| m.body.contains("was NOT removed after the merge")).collect();
        assert_eq!(kept.len(), 1, "{all:?}");
        assert!(repo.join(".worktrees/t1/unsaved.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
