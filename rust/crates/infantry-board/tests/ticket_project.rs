// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! SESSION-PROJECT-3: a new ticket's project: explicit > starter session's > open page's > sole project > none.
mod common;

use common::*;
use infantry_board::env::StaticEnv;

fn env(sole: Option<&str>) -> StaticEnv {
    StaticEnv {
        default_project: sole.map(str::to_string),
        session_projects: vec![("s-a".into(), "proj-a".into())],
        ..kotlin_daemon_env()
    }
}

fn project_of(f: &Fixture, json: &str) -> Option<String> {
    save(&f.orch, json).ticket.project_id
}

#[test]
fn order_is_explicit_starter_page_sole() {
    let f = fixture("sp3-order", env(Some("sole")));
    assert_eq!(project_of(&f, r#"{"title":"1","projectId":"exp","starterSessionId":"s-a","openProjectId":"page"}"#).as_deref(), Some("exp"));
    assert_eq!(project_of(&f, r#"{"title":"2","starterSessionId":"s-a","openProjectId":"page"}"#).as_deref(), Some("proj-a"));
    assert_eq!(project_of(&f, r#"{"title":"3","openProjectId":"page"}"#).as_deref(), Some("page"));
    assert_eq!(project_of(&f, r#"{"title":"4","starterSessionId":"unknown"}"#).as_deref(), Some("sole"));
    assert_eq!(project_of(&f, r#"{"title":"5"}"#).as_deref(), Some("sole"));
}

#[test]
fn several_projects_and_no_hint_stays_without_a_project() {
    let f = fixture("sp3-none", env(None));
    assert_eq!(project_of(&f, r#"{"title":"1"}"#), None);
    assert_eq!(project_of(&f, r#"{"title":"2","starterSessionId":"s-a"}"#).as_deref(), Some("proj-a"));
}
