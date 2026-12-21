// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! SUBTASKS-1: a ticket's steps are real subtasks. The ticket closes only when every subtask is done (with proof) or waived.
use super::*;

use infantry_board::subtasks::{Subtask, SubtaskAct, SubtaskActor};
use infantry_board::tools::{call, Caller, Ctx};
use infantry_orchestrator_api::dto::{CommentAdd, CommentAuthor};
use serde_json::{json, Map, Value};

fn tool(d: &Dispatcher, name: &str, a: Value, who: &Caller) -> Result<String, String> {
    let publish = |_e: infantry_protocol::Envelope| {};
    let state = |_s: &str| -> Option<String> { None };
    let ctx = Ctx { work: d, publish: &publish, session_state: &state };
    let m: Map<String, Value> = a.as_object().cloned().unwrap();
    call(&ctx, name, &m, who).expect("a board tool")
}

fn worker() -> Caller {
    Caller { session_id: Some("s1".into()), project_id: Some("p1".into()), ..Default::default() }
}
fn pm() -> Caller {
    Caller { session_id: Some("pm-1".into()), role: Some("pm".into()), project_id: Some("p1".into()), ..Default::default() }
}
fn owner() -> Caller {
    Caller { owner: true, ..Default::default() }
}

const ID: &str = "ticket-0000000a";

/// A started ticket (worker session s1) with three subtasks, made through the MCP create tool.
fn started(tag: &str, convert: bool) -> (Fixture, Arc<FakeLauncher>, Arc<Dispatcher>, infantry_board::LocalOrchestrator) {
    let (f, l, d, o) = setup(tag, StaticEnv { lead_mail: true, convert_numbered: convert, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&[ID]);
    tool(
        &d,
        "infantry_ticket_create",
        json!({"title": "Steps", "projectId": "p1", "role": "backend", "subtasks": [{"title": "BASE"}, {"title": "READ", "text": "read the files"}, {"title": "MODEL"}]}),
        &pm(),
    )
    .unwrap();
    start_by(&o, ID, "lead-1");
    (f, l, d, o)
}

fn list(d: &Dispatcher) -> Vec<Subtask> {
    d.board().subtasks_of(ID)
}

fn status_of(o: &infantry_board::LocalOrchestrator) -> String {
    block_on(o.get(ID.into())).unwrap().status
}

fn done(d: &Dispatcher, who: &Caller, n: &str, proof: &str) -> Result<String, String> {
    tool(d, "infantry_subtask_done", json!({"ticketId": ID, "subtaskId": n, "proof": proof}), who)
}

fn worker_author() -> CommentAuthor {
    CommentAuthor { kind: CommentAuthor::SESSION.into(), session_id: Some("s1".into()), agent_id: None }
}

// ---- 3. the model and the migration -------------------------------------------------------------------------------

#[test]
fn an_old_database_upgrades_and_keeps_its_tickets() {
    use infantry_board::{Board, StaticEnv};
    let f = fixture("subtasks-migrate", kotlin_daemon_env());
    f.env.push_ids(&["ticket-0000000a", "ticket-0000000b"]);
    save(&f.orch, r#"{"title":"Old one","projectId":"p1"}"#);
    save(&f.orch, r#"{"title":"Old two","projectId":"p1"}"#);
    let path = f.tmp.path.clone();
    drop(f.orch);
    drop(f.board);
    // Make it a version-1 board database: no subtasks table, the board module at storage version 1.
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute("DROP TABLE infantry_board_subtasks", []).unwrap();
        c.execute("UPDATE plugin_storage_versions SET version = 1 WHERE module = 'Infantry_Board'", []).unwrap();
        let v: i64 = c.query_row("SELECT version FROM plugin_storage_versions WHERE module = 'Infantry_Board'", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 1);
    }
    let db = Arc::new(infantry_core::db::Db::open(&path).unwrap());
    let board = Board::new(db, Arc::new(StaticEnv::default()));
    let v: i64 = board.db().read(|c| c.query_row("SELECT version FROM plugin_storage_versions WHERE module = 'Infantry_Board'", [], |r| r.get(0))).unwrap();
    assert_eq!(v, 2, "the board storage is at version 2");
    assert_eq!(board.list(None, None).unwrap().len(), 2, "both old tickets are kept");
    let a = board.subtask_store().unwrap().add("ticket-0000000a", "first", "", "t", 1).unwrap();
    assert_eq!((a.position, a.state.as_str()), (1, "open"));
}

// ---- 4. the rules -------------------------------------------------------------------------------------------------

#[test]
fn rule_a_ticket_with_open_subtasks_cannot_complete() {
    let (_f, _l, d, o) = started("subtasks-gate", false);
    done(&d, &worker(), "1", "commit abc").unwrap();
    let err = d.complete(ID, "all finished, commit abc", worker_author(), true).err().expect("refused").to_string();
    assert!(err.contains("2 subtask(s) not done") && err.contains("#2 [open] READ") && err.contains("#3 [open] MODEL") && !err.contains("BASE"), "{err}");
    assert_eq!(status_of(&o), "in_progress");
    // the text is kept as an issue comment
    let kinds: Vec<String> = block_on(o.comments(infantry_orchestrator_api::CommentQuery { ticket_id: ID.into(), which: Some("all".into()), kind: Some("issue".into()), limit: None })).unwrap().into_iter().map(|c| c.body).collect();
    assert!(kinds.iter().any(|b| b.contains("all finished")), "{kinds:?}");
    // a blocked subtask also keeps it open
    tool(&d, "infantry_subtask_block", json!({"ticketId": ID, "subtaskId": "2", "reason": "no access"}), &worker()).unwrap();
    done(&d, &worker(), "3", "commit def").unwrap();
    let err = d.complete(ID, "done now", worker_author(), true).err().expect("refused").to_string();
    assert!(err.contains("#2 [blocked] READ"), "{err}");
    // the ticket_done frame path obeys the same gate
    let e = block_on(o.done(TicketDone { ticket_id: ID.into(), session_id: "s1".into(), summary: "done".into(), stop_worker: false })).unwrap_err().to_string();
    assert!(e.contains("not done"), "{e}");
    assert_eq!(status_of(&o), "in_progress");
}

#[test]
fn rule_marking_done_needs_a_non_empty_proof() {
    let (_f, _l, d, _o) = started("subtasks-proof", false);
    for bad in ["", "   "] {
        let e = done(&d, &worker(), "1", bad).unwrap_err();
        assert!(e.contains("needs a proof"), "{e}");
    }
    let e = tool(&d, "infantry_subtask_done", json!({"ticketId": ID, "subtaskId": "1"}), &worker()).unwrap_err();
    assert!(e.contains("proof"), "{e}");
    assert_eq!(list(&d)[0].state, "open");
    done(&d, &worker(), "1", "cargo test: 3 passed").unwrap();
    let s = &list(&d)[0];
    assert_eq!((s.state.as_str(), s.proof.as_deref()), ("done", Some("cargo test: 3 passed")));
    assert_eq!(s.changed_by, "s1");
}

#[test]
fn rule_only_the_pm_or_owner_waives_or_reopens_and_a_worker_acts_only_on_its_own_ticket() {
    let (_f, _l, d, o) = started("subtasks-who", false);
    let w = tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "1", "reason": "not needed"}), &worker()).unwrap_err();
    assert!(w.contains("only the PM or the owner"), "{w}");
    let w = tool(&d, "infantry_subtask_reopen", json!({"ticketId": ID, "subtaskId": "1"}), &worker()).unwrap_err();
    assert!(w.contains("only the PM or the owner"), "{w}");
    // a reason is required
    let e = tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "1", "reason": " "}), &pm()).unwrap_err();
    assert!(e.contains("needs a reason"), "{e}");
    tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "1", "reason": "not needed"}), &pm()).unwrap();
    assert_eq!(list(&d)[0].state, "waived");
    tool(&d, "infantry_subtask_reopen", json!({"ticketId": ID, "subtaskId": "1"}), &owner()).unwrap();
    assert_eq!(list(&d)[0].state, "open");
    // another worker (not this ticket's session) can neither mark done nor block
    let other = Caller { session_id: Some("s9".into()), ..Default::default() };
    for e in [
        done(&d, &other, "1", "proof").unwrap_err(),
        tool(&d, "infantry_subtask_block", json!({"ticketId": ID, "subtaskId": "1", "reason": "x"}), &other).unwrap_err(),
    ] {
        assert!(e.contains("its own in_progress ticket"), "{e}");
    }
    assert_eq!(status_of(&o), "in_progress");
}

#[test]
fn rule_all_done_or_waived_completes_and_the_last_subtask_closes_the_ticket() {
    let (_f, _l, d, o) = started("subtasks-complete", false);
    done(&d, &worker(), "1", "commit a").unwrap();
    tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "2", "reason": "covered by 1"}), &pm()).unwrap();
    assert_eq!(status_of(&o), "in_progress", "one subtask is still open");
    let out = done(&d, &worker(), "3", "commit c").unwrap();
    assert!(out.contains("the ticket is completed"), "{out}");
    assert_eq!(status_of(&o), "done", "the ticket closed itself on the last subtask");
    // and a ticket with all done/waived completes by a done comment as today
    let (_f2, _l2, d2, o2) = started("subtasks-complete2", false);
    for n in ["1", "2"] {
        tool(&d2, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": n, "reason": "n/a"}), &owner()).unwrap();
    }
    // not the last one, so no auto close; a done comment by the worker would be refused (3 is open); finish 3 by a comment-free path
    let c = d2.complete(ID, "x", worker_author(), true);
    assert!(c.is_err());
    done(&d2, &worker(), "3", "p").unwrap();
    assert_eq!(block_on(o2.get(ID.into())).unwrap().status, "done");
}

#[test]
fn rule_a_forced_move_to_done_is_pm_only_and_logged_and_a_worker_never_gets_past() {
    let (_f, _l, d, o) = started("subtasks-force", false);
    // the worker: refused, force or not (the tool refuses force from a worker, the move refuses the worker)
    let e = tool(&d, "infantry_ticket_move", json!({"ticketId": ID, "status": "done"}), &worker()).unwrap_err();
    assert!(e.contains("A worker finishes the subtasks"), "{e}");
    let e = tool(&d, "infantry_ticket_move", json!({"ticketId": ID, "status": "done", "force": true}), &worker()).unwrap_err();
    assert!(e.contains("only the PM or the owner"), "{e}");
    // the PM without force: refused, naming the way out
    let e = tool(&d, "infantry_ticket_move", json!({"ticketId": ID, "status": "done"}), &pm()).unwrap_err();
    assert!(e.contains("3 subtask(s)") || e.contains("subtask(s) not done"), "{e}");
    assert!(e.contains("force"), "{e}");
    assert_eq!(status_of(&o), "in_progress");
    // with force: moves, and the ticket carries a log line
    tool(&d, "infantry_ticket_move", json!({"ticketId": ID, "status": "done", "force": true}), &pm()).unwrap();
    assert_eq!(status_of(&o), "done");
    let bodies: Vec<String> = block_on(o.comments(infantry_orchestrator_api::CommentQuery { ticket_id: ID.into(), which: Some("all".into()), kind: Some("note".into()), limit: None })).unwrap().into_iter().map(|c| c.body).collect();
    assert!(bodies.iter().any(|b| b.starts_with("[FORCED DONE]") && b.contains("#1 [open] BASE")), "{bodies:?}");
}

#[test]
fn rule_a_close_with_open_subtasks_needs_force() {
    let (_f, _l, d, o) = started("subtasks-close", false);
    let e = tool(&d, "infantry_ticket_close", json!({"ticketId": ID, "keepWorktree": true}), &pm()).unwrap_err();
    assert!(e.contains("NOT closed") && e.contains("force"), "{e}");
    assert_eq!(status_of(&o), "in_progress");
    tool(&d, "infantry_ticket_close", json!({"ticketId": ID, "keepWorktree": true, "force": true}), &pm()).unwrap();
    assert_eq!(status_of(&o), "done");
}

#[test]
fn rule_remove_only_open_and_only_before_start_or_by_the_pm() {
    let (f, _l, d, _o) = {
        let (f, l, d, o) = setup("subtasks-remove", StaticEnv { convert_numbered: false, ..kotlin_daemon_env() }, Duration::ZERO);
        f.env.push_ids(&[ID]);
        tool(&d, "infantry_ticket_create", json!({"title": "Steps", "projectId": "p1", "role": "backend", "subtasks": [{"title": "A"}, {"title": "B"}, {"title": "C"}]}), &pm()).unwrap();
        (f, l, d, o)
    };
    // before the ticket starts anyone who made it can remove an open subtask; the rest renumber
    let creator = Caller { session_id: Some("creator".into()), ..Default::default() };
    tool(&d, "infantry_subtask_remove", json!({"ticketId": ID, "subtaskId": "2"}), &creator).unwrap();
    let titles: Vec<(i64, String)> = list(&d).into_iter().map(|s| (s.position, s.title)).collect();
    assert_eq!(titles, vec![(1, "A".to_string()), (2, "C".to_string())]);
    tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "1", "reason": "x"}), &pm()).unwrap();
    let e = tool(&d, "infantry_subtask_remove", json!({"ticketId": ID, "subtaskId": "1"}), &pm()).unwrap_err();
    assert!(e.contains("only an open subtask is removed"), "{e}");
    tool(&d, "infantry_subtask_reopen", json!({"ticketId": ID, "subtaskId": "1"}), &pm()).unwrap();
    // started: a worker cannot remove, the PM can
    let o = infantry_board::LocalOrchestrator::with_dispatcher(d.clone(), f.bus.clone());
    start_by(&o, ID, "lead-1");
    let e = tool(&d, "infantry_subtask_remove", json!({"ticketId": ID, "subtaskId": "1"}), &worker()).unwrap_err();
    assert!(e.contains("only the PM or the owner"), "{e}");
    tool(&d, "infantry_subtask_remove", json!({"ticketId": ID, "subtaskId": "1"}), &pm()).unwrap();
    assert_eq!(list(&d).len(), 1);
}

// ---- 5. the API: MCP tool, frame, CLI shapes ------------------------------------------------------------------------

#[test]
fn api_the_mcp_tools_list_add_update_and_create_with_subtasks() {
    let (_f, _l, d, _o) = started("subtasks-api", false);
    let out = tool(&d, "infantry_subtask_list", json!({"ticketId": ID}), &worker()).unwrap();
    assert!(out.contains("#1 [open] BASE") && out.contains("#2 [open] READ") && out.contains("#3 [open] MODEL"), "{out}");
    tool(&d, "infantry_subtask_add", json!({"ticketId": ID, "title": "EXTRA", "text": "more"}), &pm()).unwrap();
    tool(&d, "infantry_subtask_update", json!({"ticketId": ID, "subtaskId": "4", "title": "EXTRA2"}), &pm()).unwrap();
    let s = &list(&d)[3];
    assert_eq!((s.title.as_str(), s.text.as_str(), s.position), ("EXTRA2", "more", 4));
    // every one of the eight tools is described
    let names = infantry_board::tools::names();
    for a in ["list", "add", "update", "done", "block", "waive", "reopen", "remove"] {
        assert!(names.contains(&format!("infantry_subtask_{a}")), "{a}");
    }
    // a blank subtask title refuses the whole create (no ticket is left behind)
    let e = tool(&d, "infantry_ticket_create", json!({"title": "Bad", "projectId": "p1", "subtasks": [{"title": " "}]}), &pm()).unwrap_err();
    assert!(e.contains("subtask"), "{e}");
}

#[test]
fn api_the_subtask_frames_answer_and_obey_the_same_rules() {
    use infantry_core::frames::{FrameCtx, FrameUnit};
    use infantry_protocol::Envelope;
    let (f, _l, d, _o) = started("subtasks-frames", false);
    let unit = infantry_board::BoardUnit::with_dispatcher(d.clone());
    assert!(unit.frames().contains(&"subtask_list") && unit.frames().contains(&"subtask_act"));
    let ctx = FrameCtx { conn_id: 1, owner: true, bus: f.bus.clone() };
    let list_frame = unit.handle(&Envelope::new("subtask_list", ID), &ctx).unwrap();
    assert!(list_frame[0].data.contains("\"BASE\"") && list_frame[0].data.contains("\"completed\":false"), "{}", list_frame[0].data);
    // a frame with no session is the owner: it may waive
    let act = json!({"ticketId": ID, "action": "waive", "subtaskId": "1", "reason": "n/a"}).to_string();
    unit.handle(&Envelope::new("subtask_act", act), &ctx).unwrap();
    assert_eq!(list(&d)[0].state, "waived");
    // a frame from a worker session cannot
    let mut e = Envelope::new("subtask_act", json!({"ticketId": ID, "action": "reopen", "subtaskId": "1"}).to_string());
    e.session_id = Some("s1".into());
    let err = unit.handle(&e, &ctx).unwrap_err().0;
    assert!(err.contains("only the PM or the owner"), "{err}");
}

// ---- 6. the numbered list ------------------------------------------------------------------------------------------

#[test]
fn numbered_lines_become_subtasks_on_create_and_start_and_the_text_stays() {
    let (f, _l, d, o) = setup("subtasks-numbered", StaticEnv { convert_numbered: true, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&[ID, "ticket-0000000b"]);
    let desc = "Intro line\n1. BASE: first\n2. READ: second\nnot a step\n3. MODEL: third";
    // created: converted at create
    tool(&d, "infantry_ticket_create", json!({"title": "N", "projectId": "p1", "role": "backend", "description": desc}), &pm()).unwrap();
    let titles: Vec<String> = list(&d).into_iter().map(|s| s.title).collect();
    assert_eq!(titles, vec!["BASE: first", "READ: second", "MODEL: third"]);
    assert_eq!(d.board().get(ID).unwrap().description, desc, "the description text is kept");
    // idempotent: a start converts nothing more
    start_by(&o, ID, "lead-1");
    assert_eq!(list(&d).len(), 3);
    assert_eq!(d.board().convert_numbered(ID).unwrap(), 0);
    // a ticket saved WITHOUT the conversion (an old one) is converted when it starts
    save(&f.orch, &json!({"title": "Old", "projectId": "p1", "agentId": "role:backend", "description": "1. one\n2. two"}).to_string());
    assert!(d.board().subtasks_of("ticket-0000000b").is_empty(), "a plain save does not convert");
    start_by(&o, "ticket-0000000b", "lead-1");
    assert_eq!(d.board().subtasks_of("ticket-0000000b").len(), 2, "a start converts");
}

#[test]
fn the_one_time_migration_converts_tickets_not_done_and_never_touches_done_ones() {
    let (f, _l, d, _o) = setup("subtasks-migrate-numbered", StaticEnv { convert_numbered: false, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&["ticket-0000000a", "ticket-0000000b", "ticket-0000000c"]);
    save(&f.orch, r#"{"title":"Todo","projectId":"p1","description":"1. a\n2. b"}"#);
    save(&f.orch, r#"{"title":"Done","projectId":"p1","description":"1. x\n2. y"}"#);
    save(&f.orch, r#"{"title":"Plain","projectId":"p1","description":"no list"}"#);
    mv(&f.orch, r#"{"id":"ticket-0000000b","status":"done"}"#);
    let board = d.board();
    assert_eq!(board.migrate_numbered_once().unwrap(), 2);
    assert_eq!(board.subtasks_of("ticket-0000000a").len(), 2);
    assert!(board.subtasks_of("ticket-0000000b").is_empty(), "a done ticket is not touched");
    assert!(board.subtasks_of("ticket-0000000c").is_empty());
    // once only: marked, and idempotent even when called through the plain conversion
    assert_eq!(board.migrate_numbered_once().unwrap(), 0);
    assert_eq!(board.convert_all_numbered().unwrap(), 0);
    assert_eq!(board.subtasks_of("ticket-0000000a").len(), 2);
}

#[test]
fn a_ticket_without_subtasks_keeps_the_numbered_list_fallback() {
    let (_f, _l, d, _o) = started_numbered_off();
    let err = d.complete(ID, "1: base ok.", worker_author(), true).err().expect("refused").to_string();
    assert!(err.contains("numbered list") && err.contains('2'), "{err}");
}

fn started_numbered_off() -> (Fixture, Arc<FakeLauncher>, Arc<Dispatcher>, infantry_board::LocalOrchestrator) {
    let (f, l, d, o) = setup("subtasks-fallback", StaticEnv { lead_mail: true, convert_numbered: false, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&[ID]);
    save(&f.orch, &json!({"title": "Plain", "projectId": "p1", "agentId": "role:backend", "description": "1. a\n2. b"}).to_string());
    start_by(&o, ID, "lead-1");
    (f, l, d, o)
}

// ---- 7. the brief and the false-failure rule ----------------------------------------------------------------------

#[test]
fn the_brief_lists_the_subtasks_with_ids_and_the_command_to_mark_each_done() {
    let (_f, l, d, _o) = started("subtasks-brief", false);
    let brief = l.briefs.lock().unwrap()[0].1.clone();
    let ids: Vec<String> = list(&d).into_iter().map(|s| s.id).collect();
    assert!(brief.contains("SUBTASKS of this ticket"), "{brief}");
    assert!(brief.contains(&format!("1. [open] BASE (id {})", &ids[0])), "{brief}");
    assert!(brief.contains("2. [open] READ") && brief.contains("   read the files") && brief.contains("3. [open] MODEL"), "{brief}");
    assert!(brief.contains(&format!("infantry ticket subtask done {ID} <n|id> --proof")), "{brief}");
    assert!(brief.contains("infantry_subtask_done"), "{brief}");
    assert!(brief.contains("infantry ticket subtask block"), "{brief}");
    assert!(brief.contains("The ticket closes itself when the last subtask is done"), "{brief}");
    assert!(brief.contains("If you cannot finish a subtask, block it with the reason (it posts a kind issue comment) and stop"), "{brief}");
    assert!(!brief.contains("If any item of the ticket is not finished or not proven"), "the plain finish line is replaced");
    // a ticket without subtasks keeps the plain finish line
    let (_f2, l2, _d2, _o2) = started_numbered_off();
    assert!(l2.briefs.lock().unwrap()[0].1.contains("If any item of the ticket is not finished or not proven"));
}

#[test]
fn a_blocked_subtask_is_an_issue_so_a_clean_end_is_a_question_not_a_failure() {
    let (f, _l, d, o) = started("subtasks-blocked", false);
    tool(&d, "infantry_subtask_block", json!({"ticketId": ID, "subtaskId": "2", "reason": "which base branch?"}), &worker()).unwrap();
    let issues = block_on(o.comments(infantry_orchestrator_api::CommentQuery { ticket_id: ID.into(), which: Some("all".into()), kind: Some("issue".into()), limit: None })).unwrap();
    assert!(issues.iter().any(|c| c.body.contains("[SUBTASK BLOCKED] #2 READ: which base branch?") && c.author.session_id.as_deref() == Some("s1")), "{issues:?}");
    // the worker ends clean with a done comment on top of it: the ticket stays, and nothing is reported as a failure
    block_on(o.comment_add(CommentAdd { ticket_id: ID.into(), body: "commit x".into(), kind: Some("done".into()), state: None, author: worker_author(), wake_kind: None, wake_key: None })).unwrap();
    block_on(o.on_done(infantry_orchestrator_api::DoneReport { ticket_id: ID.into(), session_id: "s1".into(), outcome: "SUCCEEDED".into(), detail: None, background_running: 0 })).unwrap();
    assert_eq!(status_of(&o), "in_progress", "a done comment does not close a ticket with open subtasks");
    let t = ticket_notes(&o, ID);
    assert!(!t.iter().any(|b| b.contains("AUTOMATIC FAILURE")), "{t:?}");
    assert!(f.env.failed.lock().unwrap().is_empty(), "{:?}", f.env.failed.lock().unwrap());
    assert!(notes(&f).iter().any(|n| n.contains("waiting for your answer")), "{:?}", notes(&f));
}

// ---- 8. events ---------------------------------------------------------------------------------------------------

#[test]
fn every_subtask_change_emits_subtask_changed() {
    let (f, _l, d, _o) = started("subtasks-events", false);
    let mut rx = f.bus.subscribe_events();
    assert_eq!(infantry_board::subtasks::EVENT, "subtask.changed");
    assert_eq!(infantry_orchestrator_api::hooks::SUBTASK_CHANGED, "subtask.changed");
    done(&d, &worker(), "1", "commit a").unwrap();
    tool(&d, "infantry_subtask_block", json!({"ticketId": ID, "subtaskId": "2", "reason": "r"}), &worker()).unwrap();
    tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "3", "reason": "r"}), &pm()).unwrap();
    let mut seen: Vec<(String, String, String)> = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if ev.name == "subtask.changed" {
            assert_eq!(ev.payload["ticketId"], ID);
            seen.push((ev.payload["action"].as_str().unwrap().into(), ev.payload["state"].as_str().unwrap().into(), ev.payload["subtaskId"].as_str().unwrap().into()));
        }
    }
    let ids: Vec<String> = list(&d).into_iter().map(|s| s.id).collect();
    assert_eq!(
        seen,
        vec![("done".to_string(), "done".to_string(), ids[0].clone()), ("block".to_string(), "blocked".to_string(), ids[1].clone()), ("waive".to_string(), "waived".to_string(), ids[2].clone())]
    );
}

#[test]
fn the_subtask_actor_shape_is_generic() {
    // the board API itself (no tool): an owner actor can do everything; no product or provider name is involved
    let (_f, _l, d, _o) = started("subtasks-generic", false);
    let all = d.board().subtask_act(&SubtaskActor::owner(), &SubtaskAct { ticket_id: ID.into(), action: "list".into(), ..Default::default() }).unwrap();
    assert_eq!(all.len(), 3);
}


#[test]
fn api_the_ticket_save_frame_creates_the_subtasks_with_the_ticket_and_refuses_them_on_an_edit() {
    use infantry_core::frames::{FrameCtx, FrameUnit};
    use infantry_protocol::Envelope;
    let (f, _l, d, _o) = setup("subtasks-save-frame", StaticEnv { convert_numbered: false, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&[ID]);
    let unit = infantry_board::BoardUnit::with_dispatcher(d.clone());
    let ctx = FrameCtx { conn_id: 1, owner: true, bus: f.bus.clone() };
    let body = json!({"title": "Framed", "projectId": "p1", "subtasks": [{"title": "one"}, {"title": "two", "text": "t"}]}).to_string();
    unit.handle(&Envelope::new("ticket_save", body), &ctx).unwrap();
    let titles: Vec<String> = list(&d).into_iter().map(|s| s.title).collect();
    assert_eq!(titles, vec!["one", "two"]);
    let edit = json!({"id": ID, "title": "Framed 2", "subtasks": [{"title": "x"}]}).to_string();
    let err = unit.handle(&Envelope::new("ticket_save", edit), &ctx).unwrap_err().0;
    assert!(err.contains("subtasks are given on a create"), "{err}");
}
