// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! The board's operations: list, get, save, move, delete. Each write loads the board inside ONE
//! immediate (write-first) transaction, applies the request and the rules in memory, writes only what
//! changed plus its `ticket_events`, commits, and then, still under the board lock so pushes reach
//! clients in commit order, hands the pushes to the caller's `publish`.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use infantry_core::db::{Db, DbError};
use infantry_orchestrator_api::dto::{
    link_type, skills_mode, status, Comment, CommentAdd, CommentAuthor, CommentQuery, Epic, EpicBaseRequest, EpicSave, NotifyEdit,
    Ticket, TicketLinkRequest, TicketMove, TicketReorder, TicketSave,
};
use infantry_orchestrator_api::{BoardAnswer, OrchError, TicketAnswer};
use infantry_protocol::Envelope;
use rusqlite::{Connection, TransactionBehavior};

use crate::comments::Comments;
use crate::env::{normalize_role, BoardEnv};
use crate::epics::Epics;
use crate::rules::{self, board_order, take, Snapshot};
use crate::store::{self, TicketRow};
use crate::subtasks::{self, Subtask, SubtaskAct, SubtaskActor, Subtasks};
use crate::views::views;

/// The wire frame types the board answers with and pushes.
pub const TICKET: &str = "ticket";
pub const TICKETS: &str = "tickets";

/// Effort levels, lowest first (`EffortLevels.ALL`).
pub use infantry_orchestrator_api::validate::EFFORT_LEVELS;
use infantry_orchestrator_api::validate::{context_limit_problem, parse_effort, role_pattern, runner_problem};

/// One ticket as a `ticket` frame, every field present.
pub fn ticket_envelope(t: &Ticket) -> Envelope {
    Envelope::new(TICKET, serde_json::to_string(t).expect("ticket json"))
}

/// The board as a `tickets` frame, in board order.
pub fn tickets_envelope(ts: &[Ticket]) -> Envelope {
    Envelope::new(TICKETS, serde_json::to_string(ts).expect("tickets json"))
}

fn failed(e: impl std::fmt::Display) -> OrchError {
    OrchError::Failed(e.to_string())
}

impl From<DbErrorWrap> for OrchError {
    fn from(e: DbErrorWrap) -> Self {
        failed(e.0)
    }
}
struct DbErrorWrap(DbError);

/// What one committed operation did.
struct Outcome {
    board: Vec<Ticket>,
    changed: Vec<String>,
    deleted: Vec<String>,
}

pub struct Board {
    db: Arc<Db>,
    env: Arc<dyn BoardEnv>,
    lock: Mutex<()>,
    epics: Epics,
    /// None when its tables could not be created (the comment calls then refuse, like Kotlin).
    comments: Option<Comments>,
    /// SUBTASKS-1: the ticket steps; None when the comment tables (and so the storage migration) failed.
    subtasks: Option<Subtasks>,
    /// PIPE-1: the project pipelines; None when its tables could not be created (the pipeline frames then refuse).
    pipeline: Option<crate::pipeline::Pipeline>,
    /// COMMENT-EVENT-1: the bus `ticket.commented` goes out on; set once by whoever composes the board.
    bus: std::sync::OnceLock<infantry_core::bus::EventBus>,
}

impl Board {
    pub fn new(db: Arc<Db>, env: Arc<dyn BoardEnv>) -> Board {
        let epics = Epics::new(db.clone(), env.clone());
        let comments = Comments::new(db.clone(), env.clone()).ok();
        let subtasks = comments.as_ref().map(|_| Subtasks::new(db.clone()));
        let pipeline = crate::pipeline::Pipeline::new(db.clone(), env.clone()).ok();
        let board = Board { db, env, lock: Mutex::new(()), epics, comments, subtasks, pipeline, bus: std::sync::OnceLock::new() };
        // SUBTASKS-1: once per database, tickets not done with a numbered description get their subtasks (best effort).
        if board.env.convert_numbered_subtasks() {
            let _ = board.migrate_numbered_once();
        }
        board
    }

    /// COMMENT-EVENT-1: the bus every comment emits `ticket.commented` on. The first attach wins (one board, one bus).
    pub fn attach_bus(&self, bus: &infantry_core::bus::EventBus) {
        let _ = self.bus.set(bus.clone());
    }

    /// PIPE-1: the project pipelines.
    pub fn pipeline(&self) -> Result<&crate::pipeline::Pipeline, OrchError> {
        self.pipeline.as_ref().ok_or_else(|| OrchError::Failed("the pipeline tables could not be created".into()))
    }

    /// The database the board works on.
    pub fn db(&self) -> &Arc<Db> {
        &self.db
    }

    pub(crate) fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The whole board's views, read in one transaction.
    fn read_views(&self) -> Result<(HashMap<String, TicketRow>, HashMap<String, Ticket>), OrchError> {
        let (rows, links, runs) = self
            .db
            .read(|c| {
                let tx = c.unchecked_transaction()?;
                let out = (store::all_tickets(&tx)?, store::all_links(&tx)?, store::all_runs(&tx)?);
                tx.finish()?;
                Ok(out)
            })
            .map_err(DbErrorWrap)?;
        let rows: HashMap<String, TicketRow> = rows.into_iter().map(|r| (r.id.clone(), r)).collect();
        let v = views(self.env.as_ref(), &rows, &links, &runs);
        Ok((rows, v))
    }

    /// The board in board order; `project_id` / `epic_id` filter (both = both must match).
    pub fn list(&self, project_id: Option<&str>, epic_id: Option<&str>) -> Result<Vec<Ticket>, OrchError> {
        let _g = self.guard();
        let (rows, mut v) = self.read_views()?;
        Ok(board_order(rows.values())
            .into_iter()
            .filter_map(|r| v.remove(&r.id))
            .filter(|t| project_id.is_none() || t.project_id.as_deref() == project_id)
            .filter(|t| epic_id.is_none() || t.epic_id.as_deref() == epic_id)
            .collect())
    }

    pub fn get(&self, id: &str) -> Result<Ticket, OrchError> {
        let wanted = rules::check_id(id).map_err(OrchError::Refused)?;
        let _g = self.guard();
        let (_, mut v) = self.read_views()?;
        v.remove(&wanted).ok_or_else(|| OrchError::Refused(format!("no ticket '{}'", take(&wanted, 80))))
    }

    /// One operation: load, apply `op`, settle, renumber, stamp, write, record events; all in one transaction.
    fn commit(&self, op: impl FnOnce(&mut Snapshot, &Connection) -> rules::Rule<()>) -> Result<Outcome, OrchError> {
        let env = self.env.clone();
        let res = self
            .db
            .write(|c| {
                let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let rows = store::all_tickets(&tx)?;
                let links = store::all_links(&tx)?;
                let runs = store::all_runs(&tx)?;
                let mut s = Snapshot::new(rows, links, env.now_ms());
                let before = views(env.as_ref(), &s.original, &s.original_links, &runs);
                if let Err(refusal) = op(&mut s, &tx) {
                    return Ok(Err(refusal)); // dropped tx = rollback
                }
                s.settle();
                s.renumber();
                s.stamp();
                let d = s.diff();
                for id in &d.deleted {
                    store::delete_ticket(&tx, id)?;
                }
                for l in &d.removed_links {
                    store::delete_link(&tx, l)?;
                }
                for r in &d.created {
                    store::insert_ticket(&tx, r)?;
                }
                for r in &d.updated {
                    store::update_ticket(&tx, r)?;
                }
                for l in &d.added_links {
                    store::insert_link(&tx, l)?;
                }
                let runs_after: Vec<_> = runs.into_iter().filter(|r| !s.deleted.contains(&r.ticket_id)).collect();
                let mut after = views(env.as_ref(), &s.rows, &s.links, &runs_after);
                let board: Vec<Ticket> =
                    board_order(s.rows.values()).into_iter().filter_map(|r| after.remove(&r.id)).collect();
                let changed: Vec<String> =
                    board.iter().filter(|t| before.get(&t.id) != Some(*t)).map(|t| t.id.clone()).collect();
                // BOARD-API-2: the typed events, in the same transaction as the change.
                for t in &board {
                    let was = before.get(&t.id).map(|b| b.status.as_str());
                    let kind = match was {
                        None => Some("created"),
                        Some(w) if w != t.status => Some(match t.status.as_str() {
                            status::IN_PROGRESS => "started",
                            status::DONE => "done",
                            _ => "moved",
                        }),
                        Some(_) if changed.contains(&t.id) => Some("updated"),
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        store::insert_event(&tx, &t.id, kind, was, Some(&t.status), s.now)?;
                    }
                }
                for id in &s.deleted {
                    store::insert_event(&tx, id, "deleted", before.get(id).map(|b| b.status.as_str()), None, s.now)?;
                }
                tx.commit()?;
                Ok(Ok(Outcome { board, changed, deleted: s.deleted.clone() }))
            })
            .map_err(DbErrorWrap)?;
        res.map_err(OrchError::Refused)
    }

    fn answer(&self, primary: &str, o: Outcome, publish: &dyn Fn(Envelope)) -> TicketAnswer {
        let by_id: HashMap<&str, &Ticket> = o.board.iter().map(|t| (t.id.as_str(), t)).collect();
        let ticket = (*by_id.get(primary).expect("primary ticket")).clone();
        if o.changed.is_empty() {
            return TicketAnswer { ticket, pushed: false };
        }
        let order = o.changed.iter().filter(|i| *i == primary).chain(o.changed.iter().filter(|i| *i != primary));
        for id in order {
            publish(ticket_envelope(by_id[id.as_str()]));
        }
        TicketAnswer { ticket, pushed: o.changed.iter().any(|i| i == primary) }
    }

    /// The work half's one write path: under the board lock, `op` in one transaction (it may write run rows on the
    /// connection), then the pushes, the `primary` ticket first and carrying `start`.
    pub(crate) fn apply(
        &self,
        primary: &str,
        start: Option<infantry_orchestrator_api::dto::TicketStart>,
        op: impl FnOnce(&mut Snapshot, &Connection) -> rules::Rule<()>,
        publish: &dyn Fn(Envelope),
    ) -> Result<TicketAnswer, OrchError> {
        let _g = self.guard();
        let mut o = self.commit(op)?;
        if let Some(t) = o.board.iter_mut().find(|t| t.id == primary) {
            t.start = start.clone();
        }
        if start.is_some() && !o.changed.iter().any(|c| c == primary) {
            // A start answer always goes to every client: the card shows why it did (not) start.
            o.changed.insert(0, primary.to_string());
        }
        Ok(self.answer(primary, o, publish))
    }

    /// Every row, link and run, read in one transaction (no board lock: a plan re-checks at commit).
    /// Who started the ticket: a session id, `owner`, or None (PIPE-AUTOCLEAN: a lead session started it).
    pub fn started_by_of(&self, id: &str) -> Option<String> {
        self.rows().ok()?.0.remove(id)?.started_by
    }

    pub(crate) fn rows(&self) -> Result<(HashMap<String, TicketRow>, Vec<store::LinkRow>, Vec<store::RunRow>), OrchError> {
        let (rows, links, runs) = self
            .db
            .read(|c| {
                let tx = c.unchecked_transaction()?;
                let out = (store::all_tickets(&tx)?, store::all_links(&tx)?, store::all_runs(&tx)?);
                tx.finish()?;
                Ok(out)
            })
            .map_err(DbErrorWrap)?;
        Ok((rows.into_iter().map(|r| (r.id.clone(), r)).collect(), links, runs))
    }

    /// One ticket's view with `start` set (a refusal answer: nothing changed, nothing pushed).
    pub(crate) fn view_with_start(&self, id: &str, start: infantry_orchestrator_api::dto::TicketStart) -> Result<Ticket, OrchError> {
        let mut t = self.get(id)?;
        t.start = Some(start);
        Ok(t)
    }

    /// Ends a run outside any board operation (a worker's exit report).
    pub(crate) fn finish_run(&self, ticket_id: &str, session_id: &str, outcome: &str, detail: &str) -> Result<bool, OrchError> {
        let now = self.env.now_ms();
        let _g = self.guard();
        self.db
            .write(|c| store::finish_run(c, ticket_id, session_id, now, outcome, detail))
            .map_err(|e| failed(e))
    }

    /// PIPE-RESTART-1: opens an ended run again (its session was resumed).
    pub(crate) fn reopen_run(&self, ticket_id: &str, session_id: &str) -> Result<bool, OrchError> {
        let _g = self.guard();
        self.db.write(|c| store::reopen_run(c, ticket_id, session_id)).map_err(|e| failed(e))
    }

    /// PIPE-RESTART-1: a run that ended clean and whose session then died in a later turn ends FAILED after all.
    pub(crate) fn amend_run(&self, ticket_id: &str, session_id: &str, outcome: &str, detail: &str) -> Result<bool, OrchError> {
        let _g = self.guard();
        self.db.write(|c| store::amend_run(c, ticket_id, session_id, outcome, detail)).map_err(|e| failed(e))
    }

    pub(crate) fn env(&self) -> &Arc<dyn BoardEnv> {
        &self.env
    }

    fn board_answer(&self, o: Outcome, publish: &dyn Fn(Envelope)) -> BoardAnswer {
        if o.changed.is_empty() && o.deleted.is_empty() {
            return BoardAnswer { tickets: o.board, pushed: false };
        }
        publish(tickets_envelope(&o.board));
        BoardAnswer { tickets: o.board, pushed: true }
    }

    /// CREATE-ONE-1: the one ticket create every surface uses (UI frame, MCP, CLI, Lua): refuses an unknown project,
    /// saves, then records `creator` (and the notify list) on the new ticket.
    pub fn create(&self, req: TicketSave, creator: &CommentAuthor, notify: Option<Vec<String>>, publish: &dyn Fn(Envelope)) -> Result<TicketAnswer, OrchError> {
        if let Some(pid) = req.project_id.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            if self.env.project_known(pid) == Some(false) {
                return Err(OrchError::Refused(format!("unknown project '{}': infantry_projects lists the project ids", take(pid, 80))));
            }
        }
        let mut req = req;
        // SUBTASKS-1: the steps given with the create; every title is checked BEFORE the ticket exists.
        let steps = req.subtasks.take().unwrap_or_default();
        let mut checked: Vec<(String, String)> = Vec::new();
        for s in &steps {
            let title = rules::check_title(&s.title).map_err(|m| OrchError::Refused(format!("subtask: {m}")))?;
            checked.push((title, s.text.clone().unwrap_or_default().trim().to_string()));
        }
        // OVERLAP-RULE-1: stale-fact guard; the brief gets "exists at <file:line>" lines (or a warning) for each backticked name.
        let root = req.project_id.as_deref().map(str::trim).filter(|p| !p.is_empty()).and_then(|p| self.env.project_root(p));
        if let (Some(root), Some(d)) = (root, req.description.as_mut()) {
            *d = crate::overlap_rule::with_facts(d, &root);
        }
        let a = self.save_inner(req, publish)?;
        // Best effort, as MCP create always was: a missing comment table never fails the create itself.
        let _ = self.record_creator(&a.ticket.id, creator, notify);
        let by = if creator.session_id.is_some() { creator.label() } else { "owner".to_string() };
        if !checked.is_empty() {
            for (title, text) in &checked {
                self.add_subtask(&a.ticket, title, text, &by)?;
            }
        } else if self.env.convert_numbered_subtasks() {
            // SUBTASKS-1 / 1B: no steps given: the description's short code (numbered list, checkboxes, `/sub a; b`)
            // becomes them (the text is kept).
            let _ = self.sync_description_steps(&a.ticket.id, &by);
        }
        Ok(a)
    }

    /// `ticket_save`: create (no id) or edit. SUBTASKS-1B: a description saved before the ticket starts also turns its
    /// short code into subtasks (see [`Self::sync_description_steps`]); `by` is "owner" here, [`Self::save_as`] names the saver.
    pub fn save(&self, req: TicketSave, publish: &dyn Fn(Envelope)) -> Result<TicketAnswer, OrchError> {
        self.save_as(req, "owner", publish)
    }

    /// [`Self::save`] by a named saver (a session id or "owner"): the name goes in the proof of a ticked line.
    pub fn save_as(&self, req: TicketSave, by: &str, publish: &dyn Fn(Envelope)) -> Result<TicketAnswer, OrchError> {
        let has_description = req.description.is_some();
        let a = self.save_inner(req, publish)?;
        if has_description && self.env.convert_numbered_subtasks() {
            let _ = self.sync_description_steps(&a.ticket.id, by);
        }
        Ok(a)
    }

    fn save_inner(&self, req: TicketSave, publish: &dyn Fn(Envelope)) -> Result<TicketAnswer, OrchError> {
        let _g = self.guard();
        let env = self.env.clone();
        let editing = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let refuse = OrchError::Refused;
        if editing.is_some() && req.subtasks.is_some() {
            return Err(refuse("subtasks are given on a create; change them with the subtask tools (infantry ticket subtask add | update | remove)".into()));
        }
        let title = req.title.as_deref().map(rules::check_title).transpose().map_err(refuse)?;
        let description = req.description.as_deref().map(rules::check_description).transpose().map_err(refuse)?;
        let clear_type = req.ticket_type.as_deref().is_some_and(|t| t.trim().is_empty());
        let ttype = req
            .ticket_type
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(rules::check_type)
            .transpose()
            .map_err(refuse)?;
        if editing.is_none() && title.is_none() {
            return Err(refuse("title is required to create a ticket".into()));
        }
        let create_status = match req.status.as_deref().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) {
            None => status::TODO.to_string(),
            Some(w) => {
                if editing.is_some() {
                    return Err(refuse("status is set on a create only; move a ticket with ticket_move".into()));
                }
                if w != status::TODO && w != status::BACKLOG {
                    return Err(refuse(format!("a new ticket enters {} or {}, not '{}'", status::TODO, status::BACKLOG, take(&w, 40))));
                }
                w
            }
        };
        let existing = match &editing {
            None => None,
            Some(w) => Some(
                self.db
                    .read(|c| store::get_ticket(c, w))
                    .map_err(DbErrorWrap)?
                    .ok_or_else(|| refuse(format!("no ticket '{}' (ticket_save creates a ticket only when it carries no id)", take(w, 80))))?,
            ),
        };
        let ex = existing.as_ref();
        let agent_id = match &req.agent_id {
            Some(a) => Some(a.trim()).filter(|s| !s.is_empty()).map(normalize_role_agent_id),
            None => ex.and_then(|e| e.agent_id.clone()),
        };
        self.validate_agent_id(agent_id.as_deref(), req.agent_id.is_some()).map_err(refuse)?;
        let trimmed = |v: &Option<String>, keep: Option<String>| match v {
            None => keep,
            Some(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        };
        let provider = match &req.provider {
            None => ex.and_then(|e| e.provider.clone()),
            Some(p) => Some(p.trim().to_lowercase()).filter(|s| !s.is_empty()),
        };
        let model = trimmed(&req.model, ex.and_then(|e| e.model.clone()));
        let project_id = req
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| ex.and_then(|e| e.project_id.clone()))
            // SESSION-PROJECT-3: explicit > starter session's > open page's > sole project (the same for every caller).
            .or_else(|| req.starter_session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).and_then(|s| env.session_project(s)))
            .or_else(|| req.open_project_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
            .or_else(|| env.default_ticket_project().filter(|s| !s.trim().is_empty()));
        let epic_id = trimmed(&req.epic_id, ex.and_then(|e| e.epic_id.clone()));
        let use_worktree = req.use_worktree.or(ex.and_then(|e| e.use_worktree));
        let worktree_branch = trimmed(&req.worktree_branch, ex.and_then(|e| e.worktree_branch.clone()));
        let include_linked = req.include_linked_tasks_context.or(ex.and_then(|e| e.include_linked_tasks_context));
        let skill_ids: Vec<String> = match &req.skill_ids {
            Some(ids) => ids.iter().map(|s| s.trim().to_string()).collect(),
            None => ex.map(|e| e.skill_ids.clone()).unwrap_or_default(),
        };
        if req.skill_ids.is_some() {
            self.require_known_skills(&skill_ids)?;
        }
        let skills_mode = match &req.skills_mode {
            Some(m) => {
                let v = m.trim().to_lowercase();
                if v != skills_mode::MERGE && v != skills_mode::REPLACE {
                    return Err(refuse(format!("skillsMode must be merge or replace, was '{}'", take(m, 40))));
                }
                v
            }
            None => ex.map(|e| e.skills_mode.clone()).unwrap_or_else(|| skills_mode::MERGE.into()),
        };
        let include_skills = req.include_skills_context.or(ex.and_then(|e| e.include_skills_context));
        let images = match &req.images {
            Some(list) => env.normalize_images(project_id.as_deref(), list).map_err(refuse)?,
            None => ex.map(|e| e.images.clone()).unwrap_or_default(),
        };
        let weight = match req.weight {
            None => ex.and_then(|e| e.weight),
            Some(0) => None,
            Some(w) if (1..=5).contains(&w) => Some(w),
            Some(w) => return Err(refuse(format!("weight must be 1..5 (or 0 to clear), was {w}"))),
        };
        let context_limit = match req.context_limit {
            None => ex.and_then(|e| e.context_limit),
            Some(0) => None,
            Some(v) => match context_limit_problem(v as i64) {
                Some(m) => return Err(refuse(m)),
                None => Some(v),
            },
        };
        let runner = match &req.runner {
            None => ex.and_then(|e| e.runner.clone()),
            Some(r) => {
                let v = r.trim().to_lowercase();
                if v.is_empty() || v == "none" {
                    None
                } else {
                    runner_problem(&v).map_or(Ok(()), |m| Err(refuse(m)))?;
                    Some(v)
                }
            }
        };
        let effort = match &req.effort {
            None => ex.and_then(|e| e.effort.clone()),
            Some(raw) => parse_effort(raw).map_err(refuse)?,
        };
        let mcp = match &req.mcp {
            None => ex.and_then(|e| e.mcp.clone()),
            Some(m) => {
                if let Some(p) = m.problem() {
                    return Err(refuse(p));
                }
                (!m.require.is_empty()).then(|| m.to_stored())
            }
        };
        // BOARD-CHECKOUT-1: a checkout is a title only; it never gets a worker, so it carries no description or executor.
        let effective_type = ttype.clone().or_else(|| if clear_type { None } else { ex.and_then(|e| e.ticket_type.clone()) });
        if effective_type.as_deref() == Some(infantry_orchestrator_api::dto::ticket_type::CHECKPOINT) {
            let desc = description.clone().or_else(|| ex.map(|e| e.description.clone())).unwrap_or_default();
            if !desc.trim().is_empty() {
                return Err(refuse("a checkpoint is a title only: it takes no description".into()));
            }
            if agent_id.is_some() || provider.is_some() || model.is_some() {
                return Err(refuse("a checkpoint never gets a worker: it takes no role, provider or model".into()));
            }
        }
        self.validate_executor_pins(agent_id.as_deref(), provider.as_deref(), model.as_deref()).map_err(refuse)?;

        let mut primary = editing.clone().unwrap_or_default();
        let outcome = self.commit(|s, _| {
            match &editing {
                None => {
                    primary = new_id(env.as_ref(), s)?;
                    let mut r = TicketRow::new(primary.clone(), title.clone().expect("create title"), create_status.clone(), s.now);
                    r.description = description.clone().unwrap_or_default();
                    r.ticket_type = ttype.clone();
                    r.agent_id = agent_id.clone();
                    r.provider = provider.clone();
                    r.model = model.clone();
                    r.use_worktree = use_worktree;
                    r.worktree_branch = worktree_branch.clone();
                    r.include_linked_tasks_context = include_linked;
                    r.skill_ids = skill_ids.clone();
                    r.skills_mode = skills_mode.clone();
                    r.include_skills_context = include_skills;
                    r.project_id = project_id.clone();
                    r.epic_id = epic_id.clone();
                    r.images = images.clone();
                    r.weight = weight;
                    r.context_limit = context_limit;
                    r.effort = effort.clone();
                    r.runner = runner.clone();
                    r.mcp = mcp.clone();
                    s.create(r);
                }
                Some(id) => {
                    let mut r = s.require(id)?;
                    let agent_changed = agent_id != r.agent_id;
                    if let Some(t) = &title {
                        r.title = t.clone();
                    }
                    r.project_id = project_id.clone();
                    r.epic_id = epic_id.clone();
                    if let Some(d) = &description {
                        r.description = d.clone();
                    }
                    if clear_type {
                        r.ticket_type = None;
                    } else if let Some(t) = &ttype {
                        r.ticket_type = Some(t.clone());
                    }
                    r.agent_id = agent_id.clone();
                    r.provider = provider.clone();
                    r.model = model.clone();
                    r.use_worktree = use_worktree;
                    r.worktree_branch = worktree_branch.clone();
                    r.include_linked_tasks_context = include_linked;
                    r.skill_ids = skill_ids.clone();
                    r.skills_mode = skills_mode.clone();
                    r.include_skills_context = include_skills;
                    r.images = images.clone();
                    r.weight = weight;
                    r.context_limit = context_limit;
                    r.effort = effort.clone();
                    r.runner = runner.clone();
                    r.mcp = mcp.clone();
                    if agent_changed {
                        r.queued_for = None;
                        r.queued_at = None;
                    }
                    s.rows.insert(id.clone(), r);
                }
            }
            Ok(())
        })?;
        Ok(self.answer(&primary, outcome, publish))
    }

    /// `ticket_move`. A move that would START a ticket (into in_progress) needs the hand-out, not built yet.
    pub fn move_lane(&self, req: TicketMove, publish: &dyn Fn(Envelope)) -> Result<TicketAnswer, OrchError> {
        let _g = self.guard();
        let refuse = OrchError::Refused;
        let id = rules::check_id(&req.id).map_err(refuse)?;
        let target_status = req.status.as_deref().map(rules::check_status).transpose().map_err(refuse)?;
        let position = req.position;
        if let Some(p) = position.filter(|p| *p < 0) {
            return Err(refuse(format!("position must be 0 or more, was {p}")));
        }
        // SUBTASKS-1: a move to done with a subtask open or blocked is refused unless forced (the PM or owner; logged by the dispatcher).
        if target_status.as_deref() == Some(status::DONE) && req.force != Some(true) {
            let was_done = self.db.read(|c| store::get_ticket(c, &id)).map_err(DbErrorWrap)?.is_some_and(|t| t.status == status::DONE);
            let open = self.unfinished_subtasks(&id);
            if !was_done && !open.is_empty() {
                return Err(refuse(subtasks::refuse_force(&id, &open)));
            }
        }
        if target_status.as_deref() == Some(status::IN_PROGRESS) {
            let current = self
                .db
                .read(|c| store::get_ticket(c, &id))
                .map_err(DbErrorWrap)?
                .ok_or_else(|| refuse(format!("no ticket '{}'", take(&id, 80))))?;
            if current.status != status::IN_PROGRESS || position.is_none() {
                return Err(OrchError::Unsupported(
                    "starting a ticket (a move into in_progress) needs the hand-out, which this board does not run yet".into(),
                ));
            }
        }
        let wont_fix_req = req.wont_fix;
        let outcome = self.commit(|s, _| {
            let row = s.require(&id)?;
            let target = target_status.clone().unwrap_or_else(|| row.status.clone());
            let holding: Vec<TicketRow> = s.holding(&id).into_iter().cloned().collect();
            if target == status::PENDING && row.status != status::PENDING && holding.is_empty() {
                return Err(format!(
                    "ticket {id} has no open prerequisite: pending is set by the daemon while a blocked_by prerequisite is open, never by hand"
                ));
            }
            if row.status == status::PENDING && target != status::PENDING && target != status::BACKLOG && !holding.is_empty() {
                let refs: Vec<&TicketRow> = holding.iter().collect();
                return Err(format!(
                    "ticket {id} is held ({}): a held ticket leaves pending by itself, once nothing holds it",
                    rules::hold_reason(&refs).unwrap_or_default()
                ));
            }
            let wont_fix = match wont_fix_req {
                Some(true) => {
                    if target != status::DONE {
                        return Err("wontFix closes a ticket as done: send status done with it".into());
                    }
                    true
                }
                _ if target != status::DONE => false,
                Some(false) => false,
                None => row.status == status::DONE && row.wont_fix,
            };
            if target != row.status || position.is_some() {
                s.place(&id, &target, position);
            }
            if let Some(r) = s.rows.get_mut(&id) {
                r.wont_fix = wont_fix;
            }
            s.named.insert(id.clone());
            Ok(())
        })?;
        Ok(self.answer(&id, outcome, publish))
    }

    /// `ticket_delete`: the ticket and its links (and runs) go; whatever it held is released.
    pub fn delete(&self, id: &str, publish: &dyn Fn(Envelope)) -> Result<BoardAnswer, OrchError> {
        let _g = self.guard();
        let wanted = rules::check_id(id).map_err(OrchError::Refused)?;
        let outcome = self.commit(|s, _| {
            let row = s.require(&wanted)?;
            // GUARD-DELETE-1: a running ticket is never deleted, on any surface (frame, MCP, CLI, orchestrator).
            if row.status == status::IN_PROGRESS {
                return Err(format!(
                    "ticket {} is in progress (worker session {}): unassign or close it first, then delete it",
                    row.id,
                    row.session_id.as_deref().unwrap_or("unknown")
                ));
            }
            s.delete(&wanted);
            Ok(())
        })?;
        Ok(self.board_answer(outcome, publish))
    }

    fn require_known_skills(&self, ids: &[String]) -> Result<(), OrchError> {
        let mut seen = std::collections::HashSet::new();
        if let Some(d) = ids.iter().find(|i| !seen.insert(i.as_str())) {
            return Err(OrchError::Refused(format!("skillIds: skill '{}' is listed twice", take(d, 80))));
        }
        let unknown = self.db.read(|c| store::unknown_skills(c, ids)).map_err(DbErrorWrap)?;
        if !unknown.is_empty() {
            let list: Vec<String> = unknown.iter().map(|u| format!("'{}'", take(u, 80))).collect();
            return Err(OrchError::Refused(format!("skillIds: unknown skill {}", list.join(", "))));
        }
        Ok(())
    }

    fn ticket_profile(&self, agent_id: &str) -> Option<crate::env::BoardAgent> {
        match agent_id.strip_prefix("role:") {
            Some(role) => self.env.agents().into_iter().find(|a| a.role.as_deref() == Some(role)),
            None => self.env.agent(agent_id),
        }
    }

    fn validate_agent_id(&self, agent_id: Option<&str>, check_catalog: bool) -> rules::Rule<()> {
        let Some(a) = agent_id else { return Ok(()) };
        if check_catalog {
            let role = match a.strip_prefix("role:") {
                Some(r) => Some(r.to_string()),
                None => self.ticket_profile(a).and_then(|p| p.role),
            };
            if let Some(m) = self.env.role_refusal(role.as_deref()) {
                return Err(m);
            }
        }
        if let Some(role) = a.strip_prefix("role:") {
            let ids = self.env.role_ids();
            if !role_pattern(role) || (check_catalog && !ids.iter().any(|i| i == role)) {
                return Err(format!(
                    "agentId '{a}' must be a profile id or role:<canonical role id>; valid role ids: {}",
                    ids.join(", ")
                ));
            }
            return Ok(());
        }
        if self.env.agent(a).is_none() {
            return Err(format!("no agent profile '{}' (agent_list shows the profiles)", take(a, 80)));
        }
        Ok(())
    }

    fn validate_executor_pins(&self, agent_id: Option<&str>, provider: Option<&str>, model: Option<&str>) -> rules::Rule<()> {
        let profile = agent_id.and_then(|a| self.ticket_profile(a));
        let profile_provider = profile.as_ref().and_then(|p| p.provider.clone());
        let sessions_default = if self.env.sessions_on() { self.env.default_provider() } else { None };
        let profile_model = profile.as_ref().and_then(|p| p.model.clone()).filter(|_| {
            provider.is_none() || provider.map(str::to_string) == profile_provider.clone().or(sessions_default.clone())
        });
        if provider.is_none() && model.is_none() && profile_provider.is_none() && profile_model.is_none() {
            return Ok(());
        }
        if !self.env.sessions_on() {
            return Err("ticket executor validation is unavailable".into());
        }
        let p = provider.map(str::to_string).or(profile_provider.clone());
        let m = model.map(str::to_string).or(profile_model);
        if let Some(why) = self.env.check_spawn(p.as_deref(), m.as_deref()) {
            return Err(why);
        }
        if let Some(model) = model {
            let pid = provider.map(str::to_string).or(profile_provider).or(self.env.default_provider()).unwrap_or_default();
            if let Some(known) = self.env.provider(&pid).and_then(|f| f.known_models) {
                if !known.iter().any(|k| k == model) {
                    let shown: Vec<&str> = known.iter().take(20).map(String::as_str).collect();
                    return Err(format!("unknown model '{}' for provider '{pid}' (it lists: {})", take(model, 80), shown.join(", ")));
                }
            }
        }
        Ok(())
    }
}

fn normalize_role_agent_id(a: &str) -> String {
    match a.strip_prefix("role:") {
        Some(r) => format!("role:{}", normalize_role(r)),
        None => a.to_string(),
    }
}

fn new_id(env: &dyn BoardEnv, s: &Snapshot) -> rules::Rule<String> {
    for _ in 0..10 {
        let c = env.new_ticket_id();
        if !s.rows.contains_key(&c) && !s.deleted.contains(&c) {
            return Ok(c);
        }
    }
    Err("could not find a free ticket id".into())
}

/// What the comment calls answer when the comment store could not start (Kotlin `CommentsWiring.UNAVAILABLE`).
pub const COMMENTS_UNAVAILABLE: &str =
    "ticket comments are unavailable: the comment store did not start (see the daemon log 'ticket comments unavailable')";

/// `ticket_link`'s request as one stored row: the asking ticket, and the link in its stored direction.
fn normalise_link(req: &TicketLinkRequest) -> rules::Rule<(String, store::LinkRow)> {
    let a = req.ticket_id.trim().to_string();
    let b = req.related_id.trim().to_string();
    if a.is_empty() || b.is_empty() {
        return Err("ticketId and relatedId are both required".into());
    }
    if a == b {
        return Err("a ticket cannot be linked to itself".into());
    }
    let row = |t: &str, r: &str, ty: &str| store::LinkRow { ticket_id: t.into(), related_id: r.into(), r#type: ty.into(), created_at: 0 };
    let ty = req.r#type.trim().to_lowercase();
    let link = match ty.as_str() {
        link_type::BLOCKED_BY | link_type::DEPENDS_ON => row(&a, &b, link_type::BLOCKED_BY),
        link_type::BLOCKS => row(&b, &a, link_type::BLOCKED_BY),
        link_type::CHILD_OF => row(&a, &b, link_type::CHILD_OF),
        link_type::PARENT_OF => row(&b, &a, link_type::CHILD_OF),
        link_type::DUPLICATES => row(&a, &b, link_type::DUPLICATES),
        link_type::DUPLICATED_BY => row(&b, &a, link_type::DUPLICATES),
        // Symmetric: one row whichever way round it was asked for.
        link_type::RELATES_TO => {
            let (lo, hi) = if a <= b { (&a, &b) } else { (&b, &a) };
            row(lo, hi, link_type::RELATES_TO)
        }
        other => return Err(format!("type '{}' is not a link type: {}", take(other, 40), link_type::ALL.join(", "))),
    };
    Ok((a, link))
}

impl Board {
    /// `ticket_link`: idempotent; `blocked_by` and `child_of` refuse a cycle.
    pub fn link(&self, req: TicketLinkRequest, publish: &dyn Fn(Envelope)) -> Result<TicketAnswer, OrchError> {
        let _g = self.guard();
        let (primary, link) = normalise_link(&req).map_err(OrchError::Refused)?;
        let outcome = self.commit(|s, _| {
            s.require(&link.ticket_id)?;
            s.require(&link.related_id)?;
            if link.r#type == link_type::BLOCKED_BY || link.r#type == link_type::CHILD_OF {
                // The new edge closes a cycle exactly when its target already reaches its source.
                if let Some(path) = s.path(&link.related_id, &link.ticket_id, &link.r#type) {
                    let sep = format!(" {} ", link.r#type);
                    return Err(format!(
                        "{} {} {} would close a cycle: {} already",
                        link.ticket_id,
                        link.r#type,
                        link.related_id,
                        path.join(&sep)
                    ));
                }
            }
            let mut l = link.clone();
            l.created_at = s.now;
            s.add_link(l);
            Ok(())
        })?;
        Ok(self.answer(&primary, outcome, publish))
    }

    /// `ticket_unlink`: refused when there is no such link.
    pub fn unlink(&self, req: TicketLinkRequest, publish: &dyn Fn(Envelope)) -> Result<TicketAnswer, OrchError> {
        let _g = self.guard();
        let (primary, link) = normalise_link(&req).map_err(OrchError::Refused)?;
        let outcome = self.commit(|s, _| {
            s.require(&link.ticket_id)?;
            s.require(&link.related_id)?;
            if !s.remove_link(&link) {
                return Err(format!(
                    "no link '{} {} {}'",
                    req.ticket_id.trim(),
                    req.r#type.trim().to_lowercase(),
                    req.related_id.trim()
                ));
            }
            Ok(())
        })?;
        Ok(self.answer(&primary, outcome, publish))
    }

    /// `ticket_reorder`: the listed tickets go on top of their columns, in order; never across columns.
    pub fn reorder(&self, req: TicketReorder, publish: &dyn Fn(Envelope)) -> Result<BoardAnswer, OrchError> {
        let _g = self.guard();
        let refuse = OrchError::Refused;
        let ids: Vec<String> = req.ids.iter().map(|i| i.trim().to_string()).collect();
        if ids.is_empty() {
            return Err(refuse("ids is empty: list the tickets to put on top, in order".into()));
        }
        let mut seen = std::collections::HashSet::new();
        if let Some(d) = ids.iter().find(|i| !seen.insert(i.as_str())) {
            return Err(refuse(format!("ids names '{}' more than once", take(d, 80))));
        }
        let wanted_status = req.status.as_deref().map(rules::check_status).transpose().map_err(refuse)?;
        let outcome = self.commit(|s, _| {
            for id in &ids {
                s.require(id)?;
            }
            if let Some(st) = &wanted_status {
                let strays: Vec<&str> = ids.iter().filter(|i| &s.rows[*i].status != st).map(String::as_str).collect();
                if !strays.is_empty() {
                    return Err(format!(
                        "{} {} not in {st}: a reorder never moves a ticket to another column (ticket_move does)",
                        strays.join(", "),
                        if strays.len() == 1 { "is" } else { "are" }
                    ));
                }
            }
            // Columns in first-appearance order, each with its listed ids.
            let mut groups: Vec<(String, Vec<String>)> = Vec::new();
            for id in &ids {
                let col = s.rows[id].status.clone();
                match groups.iter_mut().find(|(c, _)| *c == col) {
                    Some((_, v)) => v.push(id.clone()),
                    None => groups.push((col, vec![id.clone()])),
                }
            }
            for (col, listed) in groups {
                for (i, id) in listed.iter().enumerate() {
                    s.place(id, &col, Some(i as i32));
                }
                s.named.extend(listed);
            }
            Ok(())
        })?;
        Ok(self.board_answer(outcome, publish))
    }

    /// A ticket by full id or its unique (8-char) suffix, the way the comment tools find one.
    pub fn find(&self, requested: &str) -> Result<Ticket, OrchError> {
        let want = requested.trim();
        if want.is_empty() {
            return Err(OrchError::Refused("a ticket id is required".into()));
        }
        let all = self.list(None, None)?;
        if let Some(t) = all.iter().find(|t| t.id == want) {
            return Ok(t.clone());
        }
        let hits: Vec<&Ticket> = all.iter().filter(|t| t.id.ends_with(want)).collect();
        match hits.len() {
            1 => Ok(hits[0].clone()),
            0 => Err(OrchError::Refused(format!("no ticket '{}'", take(want, 80)))),
            n => Err(OrchError::Refused(format!("'{}' matches {n} tickets: use the full id", take(want, 80)))),
        }
    }

    /// Each epic's ticket ids, in board order.
    fn ticket_ids_by_epic(&self) -> Result<HashMap<String, Vec<String>>, OrchError> {
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for t in self.list(None, None)? {
            if let Some(e) = t.epic_id {
                out.entry(e).or_default().push(t.id);
            }
        }
        Ok(out)
    }

    pub fn epics(&self, project_id: &str) -> Result<Vec<Epic>, OrchError> {
        self.epics.list(project_id, &self.ticket_ids_by_epic()?)
    }

    pub fn epic(&self, id: &str) -> Result<Epic, OrchError> {
        self.epics.get(id, &self.ticket_ids_by_epic()?)
    }

    pub fn epic_save(&self, req: EpicSave) -> Result<Epic, OrchError> {
        self.epics.save(req, &self.ticket_ids_by_epic()?)
    }

    pub fn epic_base(&self, req: EpicBaseRequest) -> Result<Epic, OrchError> {
        self.epics.base(req, &self.ticket_ids_by_epic()?)
    }

    /// The epic's base branch, if set (a ticket start in the epic cuts from it).
    pub fn epic_base_branch(&self, id: &str) -> Option<String> {
        self.epics.base_branch_of(id)
    }

    /// The comment store, or the refusal Kotlin answers when it did not start.
    pub fn comment_store(&self) -> Result<&Comments, OrchError> {
        self.comments.as_ref().ok_or_else(|| OrchError::Refused(COMMENTS_UNAVAILABLE.into()))
    }

    /// Records a new ticket's creator and starting notify list (the create tool calls this).
    pub fn record_creator(&self, ticket_id: &str, creator: &CommentAuthor, notify: Option<Vec<String>>) -> Result<(), OrchError> {
        let t = self.get(ticket_id)?;
        self.comment_store()?.on_created(&t.id, t.project_id.as_deref(), creator, notify)
    }

    pub fn comment_add(&self, req: CommentAdd) -> Result<Comment, OrchError> {
        let store = self.comment_store()?;
        let t = self.find(&req.ticket_id)?;
        if req.body.trim().is_empty() {
            return Err(OrchError::Refused("a comment needs a body".into()));
        }
        let kind = req.kind.as_deref().map(|k| k.trim().to_lowercase()).filter(|k| !k.is_empty()).unwrap_or_else(|| "note".into());
        let state =
            req.state.as_deref().map(|k| k.trim().to_lowercase()).filter(|k| !k.is_empty()).unwrap_or_else(|| crate::comments::OPEN.into());
        let wake = req.wake_kind.clone().filter(|k| !k.trim().is_empty()).map(|k| (k, req.wake_key.clone().unwrap_or_default()));
        let c = store.add(&t.id, t.project_id.as_deref(), &t.title, &req.author, &kind, &state, &req.body, wake)?;
        // COMMENT-EVENT-1: the one place `ticket.commented` is emitted, so every surface (frame, MCP, CLI, Lua, sweep) emits once.
        if let Some(bus) = self.bus.get() {
            crate::local::emit_commented(bus, &c);
        }
        Ok(c)
    }

    pub fn comment_resolve(&self, id: &str, by: &CommentAuthor) -> Result<Comment, OrchError> {
        let store = self.comment_store()?;
        let missing = || OrchError::Refused(format!("no comment '{}'", take(id.trim(), 80)));
        let existing = store.get(id)?.ok_or_else(missing)?;
        store.resolve(&existing.id, by)?.ok_or_else(missing)
    }

    pub fn comments(&self, q: CommentQuery) -> Result<Vec<Comment>, OrchError> {
        let store = self.comment_store()?;
        let t = self.find(&q.ticket_id)?;
        let which = q.which.as_deref().map(str::trim).filter(|w| !w.is_empty()).unwrap_or("latestOpen");
        let kind = q.kind.as_deref().map(|k| k.trim().to_lowercase()).filter(|k| !k.is_empty());
        store.read(&t.id, which, kind.as_deref(), q.limit)
    }

    pub fn notify_edit(&self, req: NotifyEdit) -> Result<Vec<String>, OrchError> {
        let store = self.comment_store()?;
        let t = self.find(&req.ticket_id)?;
        store.edit_notify(&t.id, t.project_id.as_deref(), req.set.as_deref(), &req.add, &req.remove)
    }

    // ---- SUBTASKS-1 -------------------------------------------------------------------------------------------

    pub fn subtask_store(&self) -> Result<&Subtasks, OrchError> {
        self.subtasks.as_ref().ok_or_else(|| OrchError::Refused(COMMENTS_UNAVAILABLE.into()))
    }

    /// The ticket's subtasks in order (empty when it has none, or the store is unavailable).
    /// Whether this board keeps subtasks at all (a board without the store cannot enforce "a ticket needs subtasks").
    pub fn has_subtask_store(&self) -> bool {
        self.subtasks.is_some()
    }

    pub fn subtasks_of(&self, ticket_id: &str) -> Vec<Subtask> {
        self.subtasks.as_ref().and_then(|s| s.list(ticket_id).ok()).unwrap_or_default()
    }

    /// The subtasks that keep a ticket from completing (open or blocked). Empty = it may complete (or has none).
    pub fn unfinished_subtasks(&self, ticket_id: &str) -> Vec<Subtask> {
        subtasks::unfinished(&self.subtasks_of(ticket_id))
    }

    fn emit_subtask(&self, t: &Ticket, s: &Subtask, action: &str, by: &str) {
        if let Some(bus) = self.bus.get() {
            bus.emit(
                subtasks::EVENT,
                serde_json::json!({ "ticketId": t.id, "projectId": t.project_id, "subtaskId": s.id, "state": s.state, "action": action, "by": by, "position": s.position, "title": s.title }),
            );
        }
    }

    fn add_subtask(&self, t: &Ticket, title: &str, text: &str, by: &str) -> Result<Subtask, OrchError> {
        let s = self.subtask_store()?.add(&t.id, title, text, by, self.env.now_ms())?;
        self.emit_subtask(t, &s, "add", by);
        Ok(s)
    }

    /// Converts the numbered list of a ticket's description into subtasks (the description text is kept). Only for a
    /// ticket that is not done and has no subtask yet, so it is safe to call again. Returns how many were made.
    pub fn convert_numbered(&self, ticket_id: &str) -> Result<usize, OrchError> {
        let store = self.subtask_store()?;
        let t = self.find(ticket_id)?;
        if t.status == status::DONE || store.count(&t.id) > 0 {
            return Ok(0);
        }
        let titles = subtasks::numbered_titles(&t.description);
        for title in &titles {
            let title = rules::check_title(title).unwrap_or_else(|_| take(title, 200));
            self.add_subtask(&t, &title, "", "board")?;
        }
        Ok(titles.len())
    }

    /// SUBTASKS-1B: the description's short code (`N. x`, `- [ ] x`, `* [ ] x`, `- [x] x`, `/sub a; b; c`) becomes
    /// subtasks, BEFORE the ticket starts only (not started, not done). Idempotent: a title that already exists (any
    /// case) is never added again, so saving the same text twice changes nothing. A `- [x]` line is added as done with
    /// the proof "ticked in the description by <by>". The description text is kept. Returns how many were added.
    pub fn sync_description_steps(&self, ticket_id: &str, by: &str) -> Result<usize, OrchError> {
        let store = self.subtask_store()?;
        let t = self.find(ticket_id)?;
        if t.status == status::DONE || t.status == status::IN_PROGRESS || t.session_id.is_some() {
            return Ok(0);
        }
        let mut have: Vec<String> = store.list(&t.id)?.into_iter().map(|s| s.title.to_lowercase()).collect();
        let mut added = 0;
        for step in subtasks::description_steps(&t.description) {
            let title = rules::check_title(&step.title).unwrap_or_else(|_| take(&step.title, 200));
            if have.contains(&title.to_lowercase()) {
                continue;
            }
            have.push(title.to_lowercase());
            let mut s = store.add(&t.id, &title, "", "board", self.env.now_ms())?;
            if step.ticked {
                let proof = format!("ticked in the description by {by}");
                s = store.set_state(&s.id, subtasks::DONE, Some(&proof), None, by, self.env.now_ms())?;
            }
            self.emit_subtask(&t, &s, "add", by);
            added += 1;
        }
        Ok(added)
    }

    /// The one-time migration: every ticket NOT done, with a numbered description and no subtasks, gets its subtasks.
    /// Recorded in `plugin_storage_versions` (module `Infantry_Board.numbered_subtasks`), so it runs once; done tickets are never touched.
    pub fn migrate_numbered_once(&self) -> Result<usize, OrchError> {
        const MARK: &str = "Infantry_Board.numbered_subtasks";
        let done: Option<i64> = self
            .db
            .read(|c| {
                use rusqlite::OptionalExtension;
                c.query_row("SELECT version FROM plugin_storage_versions WHERE module = ?1", [MARK], |r| r.get(0)).optional()
            })
            .map_err(DbErrorWrap)?;
        if done.is_some() {
            return Ok(0);
        }
        let n = self.convert_all_numbered()?;
        self.db
            .write(|c| c.execute("INSERT INTO plugin_storage_versions (module, version) VALUES (?1, 1) ON CONFLICT(module) DO UPDATE SET version = 1", [MARK]))
            .map_err(DbErrorWrap)?;
        Ok(n)
    }

    /// [`Self::convert_numbered`] over every ticket that is not done (idempotent).
    pub fn convert_all_numbered(&self) -> Result<usize, OrchError> {
        let (rows, _, _) = self.rows()?;
        let mut ids: Vec<&String> = rows.values().filter(|r| r.status != status::DONE).map(|r| &r.id).collect();
        ids.sort();
        let mut n = 0;
        for id in ids {
            n += self.convert_numbered(id)?;
        }
        Ok(n)
    }

    /// The one subtask call every surface (frame, tool, CLI) goes through: the rules live here.
    pub fn subtask_act(&self, who: &SubtaskActor, req: &SubtaskAct) -> Result<Vec<Subtask>, OrchError> {
        let store = self.subtask_store()?;
        let t = self.find(&req.ticket_id)?;
        let action = req.action.trim().to_lowercase();
        if action == "list" {
            return store.list(&t.id);
        }
        if !subtasks::ACTIONS.contains(&action.as_str()) {
            return Err(OrchError::Refused(format!("unknown subtask action '{}': {}", take(&action, 40), subtasks::ACTIONS.join(" | "))));
        }
        let refuse = |m: &str| OrchError::Refused(format!("subtask {action}: {m}"));
        if t.status == status::DONE {
            return Err(refuse(&format!("ticket {} is done: move it to todo first", t.id)));
        }
        let own = t.status == status::IN_PROGRESS && who.session_id.is_some() && t.session_id == who.session_id;
        let before_start = t.status != status::IN_PROGRESS && t.session_id.is_none();
        let now = self.env.now_ms();
        let text_of = |o: &Option<String>| o.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let author = match &who.session_id {
            Some(sid) => CommentAuthor { kind: CommentAuthor::SESSION.into(), session_id: Some(sid.clone()), agent_id: None },
            None => CommentAuthor::owner(),
        };
        match action.as_str() {
            "add" => {
                if !(who.privileged || before_start) {
                    return Err(refuse(&format!("{} (a worker does not add steps to a running ticket; ask the PM)", subtasks::ONLY_PM)));
                }
                let title = rules::check_title(req.title.as_deref().unwrap_or("")).map_err(|m| refuse(&m))?;
                self.add_subtask(&t, &title, text_of(&req.text).as_deref().unwrap_or(""), &who.label)?;
            }
            "add_many" => {
                // SUBTASKS-1B: the same rule as `add`; every title is checked first, then all are added in ONE
                // transaction (none on a refusal), then one `subtask.changed` event per added subtask, in order.
                if !(who.privileged || before_start) {
                    return Err(refuse(&format!("{} (a worker does not add steps to a running ticket; ask the PM)", subtasks::ONLY_PM)));
                }
                if req.items.is_empty() {
                    return Err(refuse("give at least one title"));
                }
                let mut checked: Vec<(String, String)> = Vec::new();
                for (i, it) in req.items.iter().enumerate() {
                    let title = rules::check_title(&it.title).map_err(|m| refuse(&format!("#{} of the list: {m}; nothing was added", i + 1)))?;
                    checked.push((title, it.text.as_deref().map(str::trim).unwrap_or("").to_string()));
                }
                for s in store.add_many(&t.id, &checked, &who.label, now)? {
                    self.emit_subtask(&t, &s, "add", &who.label);
                }
            }
            "update" => {
                if !(who.privileged || before_start) {
                    return Err(refuse(subtasks::ONLY_PM));
                }
                let s = store.find(&t.id, req.subtask_id.as_deref().unwrap_or(""))?;
                let title = req.title.as_deref().map(rules::check_title).transpose().map_err(|m| refuse(&m))?;
                let text = req.text.as_deref().map(|x| x.trim().to_string());
                if title.is_none() && text.is_none() {
                    return Err(refuse("give a title and/or text"));
                }
                let s = store.set_text(&s.id, title.as_deref(), text.as_deref(), &who.label, now)?;
                self.emit_subtask(&t, &s, "update", &who.label);
            }
            "done" | "block" => {
                if !(own || who.privileged) {
                    return Err(refuse(subtasks::NOT_YOURS));
                }
                let s = store.find(&t.id, req.subtask_id.as_deref().unwrap_or(""))?;
                if s.state == subtasks::WAIVED {
                    return Err(refuse("this subtask was waived; the PM reopens it first"));
                }
                if action == "done" {
                    let proof = text_of(&req.proof).ok_or_else(|| refuse(subtasks::NEEDS_PROOF))?;
                    if s.state == subtasks::DONE {
                        return Err(refuse(&format!("#{} is already done", s.position)));
                    }
                    let s = store.set_state(&s.id, subtasks::DONE, Some(&proof), None, &who.label, now)?;
                    self.emit_subtask(&t, &s, "done", &who.label);
                } else {
                    let reason = text_of(&req.reason).ok_or_else(|| refuse(&format!("{}: say what blocks it", subtasks::NEEDS_REASON)))?;
                    if s.state == subtasks::DONE {
                        return Err(refuse(&format!("#{} is already done: the PM reopens it first", s.position)));
                    }
                    let s = store.set_state(&s.id, subtasks::BLOCKED, None, Some(&reason), &who.label, now)?;
                    self.emit_subtask(&t, &s, "block", &who.label);
                    // FAIL-NOTICE-1: a blocked subtask is an open issue comment (it wakes the notify list, and a worker
                    // that then ends clean is asking, not failing).
                    let body = format!("[SUBTASK BLOCKED] #{} {}: {reason}", s.position, s.title);
                    self.comment_add(CommentAdd { ticket_id: t.id.clone(), body, kind: Some("issue".into()), state: None, author, wake_kind: None, wake_key: None })?;
                }
            }
            "waive" | "reopen" => {
                if !who.privileged {
                    return Err(refuse(subtasks::ONLY_PM));
                }
                let s = store.find(&t.id, req.subtask_id.as_deref().unwrap_or(""))?;
                if action == "waive" {
                    let reason = text_of(&req.reason).ok_or_else(|| refuse(&format!("{}: why is this step not needed", subtasks::NEEDS_REASON)))?;
                    if s.state == subtasks::DONE {
                        return Err(refuse(&format!("#{} is already done", s.position)));
                    }
                    let s = store.set_state(&s.id, subtasks::WAIVED, None, Some(&reason), &who.label, now)?;
                    self.emit_subtask(&t, &s, "waive", &who.label);
                } else {
                    if s.state == subtasks::OPEN {
                        return Err(refuse(&format!("#{} is already open", s.position)));
                    }
                    let s = store.set_state(&s.id, subtasks::OPEN, None, None, &who.label, now)?;
                    self.emit_subtask(&t, &s, "reopen", &who.label);
                }
            }
            _ => {
                // remove: only an open subtask, only before the ticket starts, or by the PM.
                if !(who.privileged || before_start) {
                    return Err(refuse(&format!("{} (a started ticket's steps are removed by the PM)", subtasks::ONLY_PM)));
                }
                let s = store.find(&t.id, req.subtask_id.as_deref().unwrap_or(""))?;
                if s.state != subtasks::OPEN {
                    return Err(refuse(&format!("#{} is {}: only an open subtask is removed (reopen it first)", s.position, s.state)));
                }
                store.remove(&t.id, &s.id)?;
                self.emit_subtask(&t, &Subtask { state: "removed".into(), ..s }, "remove", &who.label);
            }
        }
        store.list(&t.id)
    }
}
