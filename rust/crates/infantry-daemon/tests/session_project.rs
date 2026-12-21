// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! SESSION-PROJECT-1: a session always gets a project (explicit > ticket > starter > open page > folder), and sessions
//! without one are assigned once at attach where unambiguous.
use infantry_daemon::harness::stub::Stub;
use infantry_daemon::project_rule::ProjectLookup;
use infantry_daemon::sessions::{Config, Daemon, NewOpts};
use std::sync::Arc;

struct Look {
    root: String,
}
impl ProjectLookup for Look {
    fn ticket_project(&self, t: &str) -> Option<String> {
        (t == "t1").then(|| "pt".to_string())
    }
    fn project_dirs(&self) -> Vec<(String, String)> {
        vec![("pf".into(), self.root.clone())]
    }
}

fn setup() -> (std::path::PathBuf, tokio::runtime::Runtime) {
    let dir = std::env::temp_dir().join(format!("infantry-sp-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    (dir, tokio::runtime::Runtime::new().unwrap())
}

fn opts(cwd: &std::path::Path) -> NewOpts {
    NewOpts { cwd: Some(cwd.to_string_lossy().into()), ..Default::default() }
}

#[test]
fn each_rule_in_order() {
    let (dir, rt) = setup();
    rt.block_on(async {
        let d = Daemon::new(Arc::new(Stub::default()), Config::new(dir.clone(), dir.clone())).unwrap();
        d.set_project_lookup(Arc::new(Look { root: dir.to_string_lossy().into() }));
        let pid = |id: &str| d.record(id).unwrap().project_id;
        // folder
        assert_eq!(pid(&d.launch(opts(&dir)).unwrap()).as_deref(), Some("pf"));
        // open page beats folder
        let mut o = opts(&dir);
        o.open_project = Some("page".into());
        let s = d.launch(o).unwrap();
        assert_eq!(pid(&s).as_deref(), Some("page"));
        // starter beats page
        let mut o = opts(&dir);
        o.spawner = Some(s.clone());
        o.open_project = Some("other".into());
        assert_eq!(pid(&d.launch(o).unwrap()).as_deref(), Some("page"));
        // ticket beats starter
        let mut o = opts(&dir);
        o.spawner = Some(s.clone());
        o.ticket_id = Some("t1".into());
        assert_eq!(pid(&d.launch(o).unwrap()).as_deref(), Some("pt"));
        // explicit beats ticket
        let mut o = opts(&dir);
        o.ticket_id = Some("t1".into());
        o.project_id = Some("exp".into());
        assert_eq!(pid(&d.launch(o).unwrap()).as_deref(), Some("exp"));
    });
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn migration_assigns_once_where_unambiguous() {
    let (dir, rt) = setup();
    rt.block_on(async {
        let d = Daemon::new(Arc::new(Stub::default()), Config::new(dir.clone(), dir.clone())).unwrap();
        let inside = d.launch(opts(&dir)).unwrap();
        let outside_dir = std::env::temp_dir().join(format!("infantry-sp-out-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&outside_dir).unwrap();
        let outside = d.launch(opts(&outside_dir)).unwrap();
        assert!(d.record(&inside).unwrap().project_id.is_none());
        d.set_project_lookup(Arc::new(Look { root: dir.to_string_lossy().into() }));
        assert_eq!(d.record(&inside).unwrap().project_id.as_deref(), Some("pf"));
        assert!(d.record(&outside).unwrap().project_id.is_none(), "ambiguous stays unassigned");
        assert_eq!(d.assign_missing_projects(), 0, "idempotent");
        let _ = std::fs::remove_dir_all(&outside_dir);
    });
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}
