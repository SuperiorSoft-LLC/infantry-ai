// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! The board's [`FrameUnit`]: `ticket_list`, `ticket_get`, `ticket_save`, `ticket_move`, `ticket_delete`, and (with a
//! [`Dispatcher`]) the work frames `ticket_start`, `ticket_start_next`, `ticket_assign`, `ticket_unassign`, `agent_queue`,
//! `ticket_done`; a `ticket_move` into in_progress is then a start.
//!
//! Wire rules (Kotlin `BoardFrames.kt`): a change is pushed to every client on the bus (`ticket` per
//! changed ticket, the requested one first; `tickets` after a delete). The requester gets a direct
//! answer only when nothing was pushed for its ticket, or when it sent a `requestId` (contract 1.87.0),
//! which the answer echoes. A refusal is `<frame> refused: <why>`, any other failure `<frame> failed: <what>`.
use std::sync::Arc;

use infantry_core::frames::{FrameCtx, FrameUnit, Refusal};
use infantry_orchestrator_api::dto::{
    decode_strict, AgentSwitch, CommentAuthor, Epic, EpicBaseRequest, EpicSave, TicketLinkRequest, TicketListQuery, TicketMove, TicketReorder, TicketSave,
};
use infantry_orchestrator_api::{
    AgentQueueRequest, OrchError, StartNextRequest, StartOrigin, TicketAssign, TicketClose, TicketDone, TicketRestart, TicketStartRequest, TicketUnassign,
};
use infantry_protocol::Envelope;

use crate::board::{ticket_envelope, tickets_envelope, Board};
use crate::dispatch::Dispatcher;

pub const FRAMES: &[&str] = &[
    "ticket_list",
    "ticket_get",
    "ticket_save",
    "ticket_move",
    "ticket_delete",
    "ticket_link",
    "ticket_unlink",
    "ticket_reorder",
    "epic_save",
    "epic_list",
    "epic_base",
    "archive_query",
    "archive_apply",
    "ticket_files",
    "pipeline_config",
    "pipeline_show",
    "pipeline_record",
    "pipeline_check",
    "subtask_list",
    "subtask_act",
];

/// Every frame of a unit with the work half ([`FRAMES`] plus the work frames).
pub const ALL_FRAMES: &[&str] = &[
    "ticket_list",
    "ticket_get",
    "ticket_save",
    "ticket_move",
    "ticket_delete",
    "ticket_link",
    "ticket_unlink",
    "ticket_reorder",
    "epic_save",
    "epic_list",
    "epic_base",
    "archive_query",
    "archive_apply",
    "ticket_files",
    "pipeline_config",
    "pipeline_show",
    "pipeline_record",
    "pipeline_check",
    "subtask_list",
    "subtask_act",
    "ticket_start",
    "ticket_start_next",
    "ticket_assign",
    "ticket_unassign",
    "agent_queue",
    "agent_switch",
    "ticket_done",
    "ticket_close",
    "ticket_restart",
];

pub struct BoardUnit {
    board: Arc<Board>,
    work: Option<Arc<Dispatcher>>,
}

impl BoardUnit {
    pub fn new(board: Arc<Board>) -> BoardUnit {
        BoardUnit { board, work: None }
    }

    pub fn with_dispatcher(work: Arc<Dispatcher>) -> BoardUnit {
        BoardUnit { board: work.board().clone(), work: Some(work) }
    }
}

/// One epic as an `epic` frame, every field present.
pub fn epic_envelope(e: &Epic) -> Envelope {
    Envelope::new("epic", serde_json::to_string(e).expect("epic json"))
}

/// SUBTASKS-1B: `force` (a move or close to done with subtasks not done) is for the PM or the owner. A frame does not
/// know the role of the session that sent it, so a frame from ANY session (the ticket's worker, the lead, a PM) is
/// refused when it carries `force`; the owner's frame has no session and is honored. The PM forces through the
/// tool or the CLI (`infantry ticket move|close --force`, MCP `force=true`), which know the caller's role.
pub const FORCE_NEEDS_TOOL: &str = "force is refused on a frame from a session: a frame does not know the session's role. The owner forces from the app; the PM forces with the tool or the CLI (infantry ticket move|close --force, MCP force=true), which check the role";

fn refuse_session_force(env: &Envelope, forced: bool) -> Result<(), String> {
    let from_session = env.session_id.as_deref().map(str::trim).is_some_and(|s| !s.is_empty());
    if forced && from_session {
        return Err(FORCE_NEEDS_TOOL.to_string());
    }
    Ok(())
}

fn refusal(frame: &str, e: OrchError) -> Refusal {
    match e {
        OrchError::Refused(m) => Refusal(format!("{frame} refused: {m}")),
        OrchError::Failed(m) => Refusal(format!("{frame} failed: {m}")),
        OrchError::Unsupported(m) => Refusal(format!("{frame} failed: not supported: {m}")),
    }
}

impl FrameUnit for BoardUnit {
    fn name(&self) -> &'static str {
        "board"
    }

    fn frames(&self) -> &'static [&'static str] {
        if self.work.is_some() {
            ALL_FRAMES
        } else {
            FRAMES
        }
    }

    fn handle(&self, env: &Envelope, ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        let frame = env.r#type.as_str();
        let direct = env.request_id.is_some();
        let publish = |e: Envelope| {
            ctx.bus.publish(e);
        };
        let answer = |pushed: bool, e: Envelope| -> Vec<Envelope> {
            if pushed && !direct {
                return Vec::new();
            }
            let mut e = e;
            e.request_id = env.request_id.clone();
            vec![e]
        };
        let r = |e| refusal(frame, e);
        match frame {
            "ticket_list" => {
                let q = TicketListQuery::decode(&env.data).map_err(|m| r(OrchError::Refused(m)))?;
                let mut ts = self.board.list(q.project_id.as_deref(), q.epic_id.as_deref()).map_err(r)?;
                if q.compact {
                    ts = ts.into_iter().map(|t| t.compacted()).collect();
                }
                Ok(answer(false, tickets_envelope(&ts)))
            }
            "ticket_get" => {
                let t = self.board.get(&env.data).map_err(r)?;
                Ok(answer(false, ticket_envelope(&t)))
            }
            "ticket_save" => {
                let req: TicketSave = decode_strict(&env.data, "ticket_save payload").map_err(|m| r(OrchError::Refused(m)))?;
                let creating = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_none();
                let a = if creating {
                    // CREATE-ONE-1: a frame create records its creator too: the sending session, else the owner.
                    let by = match env.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(sid) => CommentAuthor { kind: CommentAuthor::SESSION.into(), session_id: Some(sid.to_string()), agent_id: None },
                        None => CommentAuthor::owner(),
                    };
                    self.board.create(req, &by, None, &publish)
                } else {
                    self.board.save_as(req, env.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("owner"), &publish)
                }
                .map_err(r)?;
                Ok(answer(a.pushed, ticket_envelope(&a.ticket)))
            }
            "ticket_move" => {
                let req: TicketMove = decode_strict(&env.data, "ticket_move payload").map_err(|m| r(OrchError::Refused(m)))?;
                refuse_session_force(env, req.force == Some(true)).map_err(|m| r(OrchError::Refused(m)))?;
                let a = match &self.work {
                    Some(w) => w.move_lane(req, env.session_id.as_deref()),
                    None => self.board.move_lane(req, &publish),
                }
                .map_err(r)?;
                Ok(answer(a.pushed, ticket_envelope(&a.ticket)))
            }
            "ticket_start" | "ticket_start_next" | "ticket_assign" | "ticket_unassign" | "agent_queue" | "agent_switch" | "ticket_done" | "ticket_close" | "ticket_restart" => {
                let Some(w) = &self.work else { return Err(r(OrchError::Unsupported(format!("{frame} needs the work half")))) };
                let bad = |m: String| r(OrchError::Refused(m));
                let what = format!("{frame} payload");
                let a = match frame {
                    "ticket_start" => {
                        let q: TicketStartRequest = decode_strict(&env.data, &what).map_err(bad)?;
                        w.start(&q.id, StartOrigin::Move, q.started_by.as_deref().or(env.session_id.as_deref())).map_err(r)?
                    }
                    "ticket_start_next" => w.start_next(&decode_strict::<StartNextRequest>(&env.data, &what).map_err(bad)?).map_err(r)?,
                    "ticket_assign" => w.assign(&decode_strict::<TicketAssign>(&env.data, &what).map_err(bad)?).map_err(r)?,
                    "ticket_unassign" => w.unassign(&decode_strict::<TicketUnassign>(&env.data, &what).map_err(bad)?).map_err(r)?,
                    "agent_switch" => w.switch(&decode_strict::<AgentSwitch>(&env.data, &what).map_err(bad)?).map_err(r)?,
                    "agent_queue" => {
                        let s = w.agent_queue(&decode_strict::<AgentQueueRequest>(&env.data, &what).map_err(bad)?).map_err(r)?;
                        return Ok(answer(false, Envelope::new("agent_queue_state", serde_json::to_string(&s).expect("queue json"))));
                    }
                    "ticket_close" => {
                        let q = decode_strict::<TicketClose>(&env.data, &what).map_err(bad)?;
                        refuse_session_force(env, q.force).map_err(bad)?;
                        let c = w.close(&q).map_err(r)?;
                        let mut e = Envelope::new("ticket_closed", serde_json::to_string(&c).expect("close json"));
                        e.request_id = env.request_id.clone();
                        return Ok(vec![e]);
                    }
                    "ticket_restart" => {
                        let mut req = decode_strict::<TicketRestart>(&env.data, &what).map_err(bad)?;
                        if req.restarted_by.is_none() {
                            req.restarted_by = env.session_id.clone();
                        }
                        let c = w.restart(&req).map_err(r)?;
                        let mut e = Envelope::new("ticket_restarted", serde_json::to_string(&c).expect("restart json"));
                        e.request_id = env.request_id.clone();
                        return Ok(vec![e]);
                    }
                    _ => {
                        let d = w.done(&decode_strict::<TicketDone>(&env.data, &what).map_err(bad)?).map_err(r)?;
                        return Ok(answer(true, ticket_envelope(&d.ticket)));
                    }
                };
                Ok(answer(a.pushed, ticket_envelope(&a.ticket)))
            }
            "ticket_delete" => {
                let a = self.board.delete(&env.data, &publish).map_err(r)?;
                Ok(answer(a.pushed, tickets_envelope(&a.tickets)))
            }
            "ticket_link" | "ticket_unlink" => {
                let req: TicketLinkRequest =
                    decode_strict(&env.data, &format!("{frame} payload")).map_err(|m| r(OrchError::Refused(m)))?;
                let a = if frame == "ticket_link" { self.board.link(req, &publish) } else { self.board.unlink(req, &publish) }.map_err(r)?;
                Ok(answer(a.pushed, ticket_envelope(&a.ticket)))
            }
            "ticket_reorder" => {
                let req: TicketReorder = decode_strict(&env.data, "ticket_reorder payload").map_err(|m| r(OrchError::Refused(m)))?;
                let a = self.board.reorder(req, &publish).map_err(r)?;
                Ok(answer(a.pushed, tickets_envelope(&a.tickets)))
            }
            // Epic frames are always answered directly (nothing is pushed).
            "epic_save" => {
                let req: EpicSave = decode_strict(&env.data, "epic_save payload").map_err(|m| r(OrchError::Refused(m)))?;
                let e = self.board.epic_save(req).map_err(r)?;
                Ok(answer(false, epic_envelope(&e)))
            }
            "epic_base" => {
                let req: EpicBaseRequest = decode_strict(&env.data, "epic_base payload").map_err(|m| r(OrchError::Refused(m)))?;
                let e = self.board.epic_base(req).map_err(r)?;
                Ok(answer(false, epic_envelope(&e)))
            }
            "epic_list" => {
                let es = self.board.epics(&env.data).map_err(r)?;
                Ok(answer(false, Envelope::new("epics", serde_json::to_string(&es).expect("epics json"))))
            }
            // ARCHIVE-1: answered directly with `archive_report`; a move also pushes the board (`tickets`).
            "archive_query" | "archive_apply" => {
                let req: crate::archive::ArchiveRequest = serde_json::from_str(&env.data).map_err(|e| r(OrchError::Refused(format!("{frame} payload: {e}"))))?;
                let rep = if frame == "archive_query" { self.board.archive_query(&req) } else { self.board.archive_apply(&req, &publish) }.map_err(r)?;
                Ok(answer(false, rep.envelope()))
            }
            // TICKET-FILES: answered directly with `ticket_files_report`.
            "ticket_files" => {
                let q: crate::ticket_files::TicketFilesQuery = serde_json::from_str(&env.data).map_err(|e| r(OrchError::Refused(format!("ticket_files payload: {e}"))))?;
                let text = self.board.ticket_files_query(&q).map_err(r)?;
                Ok(answer(false, crate::ticket_files::report_envelope(&text)))
            }
            // SUBTASKS-1: `subtask_list` (data = a ticket id) and `subtask_act` (a SubtaskAct) answer `subtasks`
            // `{ticketId, subtasks, completed}`. A frame with no session is the owner; a session is a worker.
            "subtask_list" | "subtask_act" => {
                let req = if frame == "subtask_list" {
                    crate::subtasks::SubtaskAct { ticket_id: env.data.trim().to_string(), action: "list".into(), ..Default::default() }
                } else {
                    decode_strict::<crate::subtasks::SubtaskAct>(&env.data, "subtask_act payload").map_err(|m| r(OrchError::Refused(m)))?
                };
                let session = env.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                let actor = crate::subtasks::SubtaskActor { label: session.clone().unwrap_or_else(|| "owner".into()), privileged: session.is_none(), session_id: session };
                let (all, completed) = match &self.work {
                    Some(w) => w.subtask_act(&actor, &req),
                    None => self.board.subtask_act(&actor, &req).map(|a| (a, false)),
                }
                .map_err(r)?;
                let t = self.board.find(&req.ticket_id).map_err(r)?;
                let e = crate::subtasks::frame(&t.id, &all, completed);
                // SUBTASKS-4: with the work half the dispatcher already pushed this change to every client.
                if frame == "subtask_act" && self.work.is_none() {
                    publish(e.clone());
                }
                Ok(answer(false, e))
            }
            // PIPE-1: every pipeline frame answers `pipeline_state`; a change is pushed to every client.
            "pipeline_config" | "pipeline_show" | "pipeline_record" | "pipeline_check" => {
                let (e, changed) = self.board.pipeline().map_err(r)?.answer(frame, &env.data, env.session_id.as_deref()).map_err(r)?;
                if changed {
                    publish(e.clone());
                }
                Ok(answer(changed, e))
            }
            other => Err(Refusal(format!("{other} refused: not a board frame"))),
        }
    }
}
