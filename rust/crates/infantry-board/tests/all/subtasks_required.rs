// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! SUBTASKS-REQUIRED-1: a ticket with no subtasks cannot be started by any path (start, move to in_progress, assign, the agent
//! queue, start-next), with a plain reason; the owner's setting `tickets.requireSubtasks` switches the rule off.
use super::*;

use infantry_board::subtasks::SubtaskAct;
use infantry_board::env::BoardAgent;
use infantry_orchestrator_api::dto::{TicketAssign, TicketMove};
use infantry_orchestrator_api::AgentQueueRequest;

const ID: &str = "ticket-0000000a";

fn env(require: bool) -> StaticEnv {
    StaticEnv {
        lane_cap: 10,
        require_subtasks: require,
        agents: vec![BoardAgent { id: Some("agent-1".into()), name: "Bob".into(), role: Some("backend".into()), ..Default::default() }],
        ..kotlin_daemon_env()
    }
}

fn bare(f: &Fixture) {
    f.env.push_ids(&[ID]);
    save(&f.orch, r#"{"title":"No steps","projectId":"p1","agentId":"role:backend"}"#);
}

fn add_step(d: &Dispatcher) {
    let who = infantry_board::subtasks::SubtaskActor::owner();
    let req: SubtaskAct = serde_json::from_value(serde_json::json!({"ticketId": ID, "action": "add", "title": "ONE"})).unwrap();
    d.subtask_act(&who, &req).unwrap();
}

fn refused_with_reason(a: &infantry_orchestrator_api::TicketAnswer) -> String {
    let s = a.ticket.start.as_ref().expect("a start answer");
    assert!(!s.ok, "must not start: {s:?}");
    assert_eq!(s.reason, reason::REFUSED, "{s:?}");
    s.detail.clone().unwrap_or_default()
}

#[test]
fn start_is_refused_with_a_plain_reason_and_the_ticket_stays_todo() {
    let (f, launcher, _d, o) = setup("req-start", env(true), Duration::ZERO);
    bare(&f);
    let why = refused_with_reason(&start(&o, ID));
    assert!(why.contains("has no subtasks") && why.contains("cannot be started") && why.contains("tickets.requireSubtasks"), "{why}");
    assert_eq!(block_on(o.get(ID.into())).unwrap().status, "todo");
    assert_eq!(launcher.n.load(Ordering::SeqCst), 0, "no worker was launched");
}

#[test]
fn a_ticket_with_a_subtask_starts() {
    let (f, _l, d, o) = setup("req-ok", env(true), Duration::ZERO);
    bare(&f);
    add_step(&d);
    let a = start(&o, ID);
    assert_eq!(a.ticket.start.as_ref().map(|s| s.reason.as_str()), Some(reason::STARTED), "{:?}", a.ticket.start);
    assert_eq!(block_on(o.get(ID.into())).unwrap().status, "in_progress");
}

#[test]
fn a_move_into_in_progress_is_refused_too() {
    let (f, _l, _d, o) = setup("req-move", env(true), Duration::ZERO);
    bare(&f);
    let a = block_on(o.move_lane(TicketMove { id: ID.into(), status: Some("in_progress".into()), position: None, wont_fix: None, force: None })).unwrap();
    assert!(refused_with_reason(&a).contains("has no subtasks"));
    assert_eq!(block_on(o.get(ID.into())).unwrap().status, "todo");
}

#[test]
fn assign_is_refused_and_puts_no_agent_on_the_ticket() {
    let (f, _l, d, o) = setup("req-assign", env(true), Duration::ZERO);
    bare(&f);
    let e = d.assign(&TicketAssign { id: ID.into(), agent_id: "agent-1".into(), queue: false, at: None }).unwrap_err().to_string();
    assert!(e.contains("has no subtasks"), "{e}");
    let t = block_on(o.get(ID.into())).unwrap();
    assert_eq!(t.status, "todo");
    assert_eq!(t.agent_id.as_deref(), Some("role:backend"), "the ticket's own role is unchanged");
}

#[test]
fn queueing_on_an_agent_is_refused() {
    let (f, _l, d, _o) = setup("req-queue", env(true), Duration::ZERO);
    bare(&f);
    let e = d.agent_queue(&AgentQueueRequest { agent_id: "agent-1".into(), action: "add".into(), ticket_id: Some(ID.into()), at: None }).unwrap_err().to_string();
    assert!(e.contains("has no subtasks"), "{e}");
    let e = d.assign(&TicketAssign { id: ID.into(), agent_id: "agent-1".into(), queue: true, at: None }).unwrap_err().to_string();
    assert!(e.contains("has no subtasks"), "{e}");
}

#[test]
fn start_next_skips_a_ticket_without_subtasks() {
    let (f, launcher, d, _o) = setup("req-next", env(true), Duration::ZERO);
    bare(&f);
    let r = d.start_next(&infantry_orchestrator_api::StartNextRequest { project_id: None, agent_id: None, started_by: None });
    assert!(r.is_err() || r.as_ref().is_ok_and(|a| !a.ticket.start.as_ref().is_some_and(|s| s.ok)), "{r:?}");
    assert_eq!(launcher.n.load(Ordering::SeqCst), 0);
}

#[test]
fn the_owner_setting_off_lets_a_bare_ticket_start() {
    let (f, _l, _d, o) = setup("req-off", env(false), Duration::ZERO);
    bare(&f);
    let a = start(&o, ID);
    assert_eq!(a.ticket.start.as_ref().map(|s| s.reason.as_str()), Some(reason::STARTED), "{:?}", a.ticket.start);
}
