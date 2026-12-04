// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! SWAP-ALLOW-1: a model or role swap passes the same start-allow check as a start; a refused swap changes nothing.
use infantry_daemon::harness::stub::Stub;
use infantry_daemon::sessions::{Config, Daemon, NewOpts};
use infantry_protocol::agents::SessionSwap;
use std::sync::Arc;

fn swap(id: &str, model: Option<&str>, role: Option<&str>) -> SessionSwap {
    SessionSwap { session_id: id.into(), provider: "stub".into(), model: model.map(Into::into), effort: None, role: role.map(Into::into), display_name: None }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_swap_to_a_disallowed_model_or_role_is_refused_like_a_start() {
    let dir = std::env::temp_dir().join(format!("infantry-daemon-swap-allow-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let daemon = Daemon::new(Arc::new(Stub::default()), Config::new(dir.clone(), dir.clone())).unwrap();
    daemon.set_start_allow(Arc::new(|| (vec!["ok-*".to_string()], vec!["pm".to_string(), "backend".to_string()])));
    let start = daemon.launch(NewOpts { model: Some("bad-1".into()), role: Some("pm".into()), ..Default::default() }).unwrap_err();
    assert!(start.contains("not an allowed model"), "{start}");
    let id = daemon.launch(NewOpts { model: Some("ok-1".into()), role: Some("pm".into()), ..Default::default() }).unwrap();

    let e = daemon.swap(swap(&id, Some("bad-1"), None)).unwrap_err();
    assert!(e.contains("not an allowed model"), "{e}");
    let rec = daemon.record(&id).unwrap();
    assert_eq!(rec.model.as_deref(), Some("ok-1"), "a refused swap leaves the model");

    let e = daemon.swap(swap(&id, Some("ok-2"), Some("designer"))).unwrap_err();
    assert!(e.contains("not an allowed role"), "{e}");
    assert_eq!(daemon.record(&id).unwrap().role.as_deref(), Some("pm"), "a refused swap leaves the role");

    daemon.swap(swap(&id, Some("ok-2"), Some("backend"))).expect("an allowed model and role swap");
    let rec = daemon.record(&id).unwrap();
    assert_eq!((rec.model.as_deref(), rec.role.as_deref()), (Some("ok-2"), Some("backend")));
    let _ = std::fs::remove_dir_all(&dir);
}
