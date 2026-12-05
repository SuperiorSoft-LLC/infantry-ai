// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! RESUME-FALLBACK-1: a ticket whose worker failed lost its branch record, but its own worktree
//! (`.worktrees/<ticket branch>`, on the ticket's branch) is still there. The next start re-adopts it instead of
//! refusing ("the ticket has no record of it") and leaving the PM to remove the worktree by hand. TEMP repo only.
use infantry_projects::git::{GitCli, SystemGit};
use infantry_projects::ticket_branches::{branch_for, TicketBranchOutcome, TicketBranchRequest, TicketBranches};
use std::path::Path;
use std::sync::Arc;

fn git() -> SystemGit {
    let mut g = SystemGit::new();
    for (k, v) in [("GIT_AUTHOR_NAME", "T"), ("GIT_AUTHOR_EMAIL", "t@e.x"), ("GIT_COMMITTER_NAME", "T"), ("GIT_COMMITTER_EMAIL", "t@e.x"), ("GIT_CONFIG_NOSYSTEM", "1")] {
        g.extra_env.push((k.into(), v.into()));
    }
    g
}

fn sh(g: &SystemGit, dir: &Path, args: &[&str]) -> String {
    let r = g.run(dir, args).unwrap();
    assert!(r.ok(), "git {args:?}: {}", r.err());
    r.out().trim().to_string()
}

fn req(repo: &Path, recorded: Option<(&str, &str)>) -> TicketBranchRequest {
    TicketBranchRequest {
        ticket_id: "ticket-3c9c0463".into(),
        title: "PHONE-TASKS-1 swipe up".into(),
        repo: repo.to_path_buf(),
        base_branch: "main".into(),
        recorded_branch: recorded.map(|r| r.0.to_string()),
        recorded_base: recorded.map(|r| r.1.to_string()),
    }
}

#[test]
fn a_start_after_a_failed_worker_re_adopts_the_tickets_own_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let g = git();
    sh(&g, &repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    sh(&g, &repo, &["add", "."]);
    sh(&g, &repo, &["commit", "-q", "-m", "first"]);
    let base = sh(&g, &repo, &["rev-parse", "HEAD"]);
    let shared: Arc<dyn GitCli> = Arc::new(g.clone());
    let tb = TicketBranches::new(shared);

    // The first start cuts the branch and its worktree; the worker commits on it.
    let TicketBranchOutcome::Ready { worktree, .. } = tb.ensure(&req(&repo, None)) else { panic!("first start refused") };
    let wt = Path::new(&worktree.path).to_path_buf();
    std::fs::write(wt.join("b.txt"), "work\n").unwrap();
    sh(&g, &wt, &["add", "."]);
    sh(&g, &wt, &["commit", "-q", "-m", "worker commit"]);
    // main moves on meanwhile.
    std::fs::write(repo.join("c.txt"), "later\n").unwrap();
    sh(&g, &repo, &["add", "."]);
    sh(&g, &repo, &["commit", "-q", "-m", "main later"]);

    // The worker failed and the ticket lost its record: the next start re-adopts the same worktree and branch.
    match tb.ensure(&req(&repo, None)) {
        TicketBranchOutcome::Ready { worktree: again, note, .. } => {
            assert_eq!(again.branch, branch_for("ticket-3c9c0463", "PHONE-TASKS-1 swipe up"));
            assert_eq!(Path::new(&again.path), wt.as_path());
            assert_eq!(again.base, base, "the base is where the branch left main, not today's main");
            assert!(note.as_deref().is_some_and(|n| n.contains("re-adopted")), "{note:?}");
        }
        TicketBranchOutcome::Refused(why) => panic!("start after a failed worker was refused: {why}"),
    }
    assert!(wt.join("b.txt").is_file(), "the worker's commit is kept");
}

#[test]
fn a_branch_of_the_same_name_outside_its_worktree_is_still_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let g = git();
    sh(&g, &repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    sh(&g, &repo, &["add", "."]);
    sh(&g, &repo, &["commit", "-q", "-m", "first"]);
    let branch = branch_for("ticket-3c9c0463", "PHONE-TASKS-1 swipe up");
    sh(&g, &repo, &["branch", &branch]);
    let shared: Arc<dyn GitCli> = Arc::new(g.clone());
    let tb = TicketBranches::new(shared);
    assert!(matches!(tb.ensure(&req(&repo, None)), TicketBranchOutcome::Refused(w) if w.contains("no record")));
}
