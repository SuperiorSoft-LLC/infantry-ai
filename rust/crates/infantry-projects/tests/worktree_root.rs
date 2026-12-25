// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! PATH-SCOPE-4: where a ticket's worktree is cut. New cuts go to the worktree root when one is set; a worktree that
//! already exists stays where it is (never moved under a running session). TEMP repositories only.
use infantry_projects::git::{GitCli, SystemGit};
use infantry_projects::service::GitViewConfig;
use infantry_projects::ticket_branches::{TicketBranchOutcome, TicketBranchRequest};
use infantry_projects::Projects;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn git() -> SystemGit {
    let mut g = SystemGit::new();
    for (k, v) in [("GIT_AUTHOR_NAME", "T"), ("GIT_AUTHOR_EMAIL", "t@e.x"), ("GIT_COMMITTER_NAME", "T"), ("GIT_COMMITTER_EMAIL", "t@e.x"), ("GIT_CONFIG_NOSYSTEM", "1")] {
        g.extra_env.push((k.into(), v.into()));
    }
    g
}

fn repo_in(tmp: &Path) -> (SystemGit, PathBuf) {
    let repo = tmp.join("myrepo");
    std::fs::create_dir_all(&repo).unwrap();
    let g = git();
    for a in [vec!["init", "-q", "-b", "main"], vec!["commit", "-q", "--allow-empty", "-m", "first"]] {
        assert!(g.run(&repo, &a).unwrap().ok());
    }
    (g, repo)
}

fn req(repo: &Path, id: &str, recorded: Option<&str>) -> TicketBranchRequest {
    TicketBranchRequest {
        ticket_id: id.into(),
        title: "Root test".into(),
        repo: repo.to_path_buf(),
        base_branch: "main".into(),
        recorded_branch: recorded.map(String::from),
        recorded_base: None,
    }
}

fn ready(o: TicketBranchOutcome) -> infantry_projects::wire::TicketWorktree {
    match o {
        TicketBranchOutcome::Ready { worktree, .. } => worktree,
        TicketBranchOutcome::Refused(why) => panic!("refused: {why}"),
    }
}

fn same(a: &str, b: &Path) -> bool {
    a.replace('\\', "/").to_lowercase() == b.to_string_lossy().replace('\\', "/").to_lowercase()
}

#[test]
fn without_a_root_a_cut_stays_in_the_repo_worktrees_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let (g, repo) = repo_in(tmp.path());
    let p = Projects::new(Arc::new(g), None, GitViewConfig::default()).unwrap();
    let w = ready(p.branches.ensure(&req(&repo, "ticket-aaaa1111", None)));
    assert!(Path::new(&w.path).starts_with(repo.join(".worktrees")), "{}", w.path);
}

#[test]
fn a_new_cut_goes_to_the_root_and_an_old_worktree_stays_put() {
    let tmp = tempfile::tempdir().unwrap();
    let (g, repo) = repo_in(tmp.path());
    let p = Projects::new(Arc::new(g), None, GitViewConfig::default()).unwrap();
    // Cut BEFORE any root exists: the old place.
    let old = ready(p.branches.ensure(&req(&repo, "ticket-bbbb2222", None)));
    std::fs::write(Path::new(&old.path).join("work.txt"), "unsaved\n").unwrap();

    let root = tmp.path().join("os").join("worktrees");
    let cell: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(Some(root.clone())));
    let c = cell.clone();
    p.branches.set_root(Arc::new(move || c.lock().unwrap().clone()));

    // The old ticket (a restart, a re-ensure) keeps its folder and its uncommitted file.
    let again = ready(p.branches.ensure(&req(&repo, "ticket-bbbb2222", Some(&old.branch))));
    assert_eq!(again.path, old.path, "an existing worktree is never moved");
    assert!(Path::new(&again.path).join("work.txt").exists());

    // A new ticket lands under the root, in a folder named for the repository.
    let new = ready(p.branches.ensure(&req(&repo, "ticket-cccc3333", None)));
    assert!(Path::new(&new.path).starts_with(root.join("myrepo")), "{}", new.path);
    assert!(Path::new(&new.path).join(".git").exists());

    // The root moves: the ticket cut under the first root is still found where it is.
    let root2 = tmp.path().join("elsewhere");
    *cell.lock().unwrap() = Some(root2);
    let found = ready(p.branches.ensure(&req(&repo, "ticket-cccc3333", Some(&new.branch))));
    assert!(same(&found.path, Path::new(&new.path)), "{} vs {}", found.path, new.path);

    // A worktree whose folder is gone is re-attached at the CURRENT root.
    assert!(p.git.run(&repo, &["worktree", "remove", "--force", &new.path]).unwrap().ok());
    let back = ready(p.branches.ensure(&req(&repo, "ticket-cccc3333", Some(&new.branch))));
    assert!(Path::new(&back.path).starts_with(tmp.path().join("elsewhere").join("myrepo")), "{}", back.path);
}
