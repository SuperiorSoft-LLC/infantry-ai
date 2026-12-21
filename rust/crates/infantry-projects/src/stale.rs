// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! Ticket worktrees that outlived their ticket: find them (read-only) and remove one that is safe to remove.
//!
//! `remove_if_merged` never uses `--force` and never deletes a folder itself: only `git worktree remove` (which
//! refuses a dirty tree) and `git worktree prune`. It skips, and says why, when the branch is not merged into the base,
//! the tree has uncommitted changes, or a live session works in it. The branch is kept (the archive).
use crate::git::{self, SharedGit};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One linked worktree of a repository, as `git worktree list --porcelain` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub path: PathBuf,
    pub branch: Option<String>,
}

/// What the read-only report knows about one worktree. Ticket fields are filled by the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleEntry {
    pub path: String,
    pub branch: Option<String>,
    pub ticket_id: Option<String>,
    pub ticket_status: Option<String>,
    pub merged: bool,
    pub dirty: bool,
    pub live: bool,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removal {
    Removed,
    Skipped(String),
}

/// The linked worktrees of `root` (the main checkout, listed first by git, is left out).
pub fn list(git: &SharedGit, root: &Path) -> Vec<Listed> {
    let r = git::run(&**git, root, &["worktree", "list", "--porcelain"]);
    if !r.ok() {
        return Vec::new();
    }
    let mut out: Vec<Listed> = Vec::new();
    for block in r.out().replace("\r\n", "\n").split("\n\n") {
        let mut path = None;
        let mut branch = None;
        for line in block.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                path = Some(PathBuf::from(p.trim()));
            } else if let Some(b) = line.strip_prefix("branch ") {
                branch = Some(b.trim().strip_prefix("refs/heads/").unwrap_or(b.trim()).to_string());
            }
        }
        if let Some(path) = path {
            out.push(Listed { path, branch });
        }
    }
    if !out.is_empty() {
        out.remove(0);
    }
    out
}

/// True when `branch` is an ancestor of `base` (everything on it is in the base).
pub fn is_merged(git: &SharedGit, root: &Path, branch: &str, base: &str) -> bool {
    git::run(&**git, root, &["merge-base", "--is-ancestor", branch, base]).ok()
}

/// True when the tree at `path` has uncommitted or untracked changes. An unreadable tree counts as dirty.
pub fn is_dirty(git: &SharedGit, path: &Path) -> bool {
    let r = git::run(&**git, path, &["--no-optional-locks", "status", "--porcelain=v1", "--untracked-files=all"]);
    !r.ok() || !r.out().trim().is_empty()
}

/// Bytes under `path` (files only; a symlink is counted as itself, never followed).
pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if let Ok(m) = e.metadata() {
                total += m.len();
            }
        }
    }
    total
}

/// The build output folders a worktree can hold (relative to its root): cargo targets and node build output. Never source.
pub const BUILD_DIRS: [&str; 7] = ["rust/target", "app/src-tauri/target", "target", "app/node_modules", "node_modules", "app/shell/dist", "app/packages/ui/dist"];

/// How many times a locked folder is retried, and the wait between tries.
pub const REMOVE_TRIES: u32 = 4;
pub const REMOVE_RETRY_MS: u64 = 750;

/// What [`remove_build_dirs`] did: the bytes freed and the folders it could not delete (with the error), for a loud log.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct BuildClean {
    pub freed: u64,
    pub failed: Vec<(PathBuf, String)>,
}

/// Delete the build folders under the worktree `path` (the worktree and its branch stay) with a plain recursive delete;
/// a locked file is retried [`REMOVE_TRIES`] times, then reported in `failed`. A symlink is left alone.
pub fn remove_build_dirs(path: &Path) -> BuildClean {
    remove_build_dirs_with(path, REMOVE_TRIES, std::time::Duration::from_millis(REMOVE_RETRY_MS))
}

pub fn remove_build_dirs_with(path: &Path, tries: u32, wait: std::time::Duration) -> BuildClean {
    let mut out = BuildClean::default();
    for rel in BUILD_DIRS {
        let d = path.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&d) else { continue };
        if !meta.is_dir() {
            continue;
        }
        let size = dir_size(&d);
        let mut last = None;
        for attempt in 0..tries.max(1) {
            match std::fs::remove_dir_all(&d) {
                Ok(()) => {
                    last = None;
                    break;
                }
                Err(e) if !d.exists() => {
                    let _ = e;
                    last = None;
                    break;
                }
                Err(e) => {
                    last = Some(e.to_string());
                    if attempt + 1 < tries {
                        std::thread::sleep(wait);
                    }
                }
            }
        }
        match last {
            None => out.freed += size,
            Some(e) => out.failed.push((d, e)),
        }
    }
    out
}

/// Report one worktree (git facts and size). `live` and the ticket are the caller's to fill.
pub fn inspect(git: &SharedGit, root: &Path, base: &str, l: &Listed, with_size: bool) -> StaleEntry {
    let exists = l.path.join(".git").exists();
    StaleEntry {
        path: l.path.to_string_lossy().into_owned(),
        branch: l.branch.clone(),
        ticket_id: None,
        ticket_status: None,
        merged: l.branch.as_deref().is_some_and(|b| is_merged(git, root, b, base)),
        dirty: exists && is_dirty(git, &l.path),
        live: false,
        size_bytes: if with_size { dir_size(&l.path) } else { 0 },
    }
}

/// The folder under a repository's main checkout that holds its managed worktrees (ticket and session worktrees).
pub const WORKTREE_DIR: &str = ".worktrees";

/// The base a ticket's branch merges into: its epic's base when set, else the project's, else `HEAD`.
/// WT-CLEAN-1: the sweep used the project's base only, so a ticket of an epic based on another branch (e.g.
/// `origin/battalion-os`) never counted as merged and its worktree was never removed.
pub fn ticket_base(epic_base: Option<String>, project_base: Option<String>) -> String {
    [epic_base, project_base].into_iter().flatten().map(|b| b.trim().to_string()).find(|b| !b.is_empty()).unwrap_or_else(|| "HEAD".into())
}

/// True when every commit on `branch` is on some remote-tracking ref (nothing would exist only in this clone).
pub fn is_pushed(git: &SharedGit, root: &Path, branch: &str) -> bool {
    let r = git::run(&**git, root, &["rev-list", "--count", branch, "--not", "--remotes"]);
    r.ok() && r.out().trim() == "0"
}

/// True when `path` is inside `root`'s managed worktree folder (never the main checkout, never a folder elsewhere).
pub fn is_managed(root: &Path, path: &Path) -> bool {
    let dir = root.join(WORKTREE_DIR);
    crate::paths::contains(&dir, path) && !crate::paths::contains(path, &dir)
}

/// PATH-SCOPE-5: [`is_managed`], or strictly inside the worktree root (`paths.worktreeRoot`, else the OS-root default) where
/// new ticket worktrees are cut. The root must be at least two folders deep: a drive or a top folder is never a worktree root,
/// so nothing is ever found by listing a drive. Callers still act only on worktrees git lists.
pub fn is_managed_in(root: &Path, path: &Path, worktree_root: Option<&Path>) -> bool {
    is_managed(root, path)
        || worktree_root.is_some_and(|w| w.ancestors().count() >= 3 && crate::paths::contains(w, path) && !crate::paths::contains(path, w))
}

/// Remove the worktree at `path` when its `branch` is merged into `base`, it is clean and no session is live in it.
pub fn remove_if_merged(git: &SharedGit, root: &Path, path: &Path, branch: &str, base: &str, live: bool) -> Removal {
    remove_if_safe(git, root, path, branch, base, live, false)
}

/// Why the worktree at `path` may NOT be removed, or None when it is safe: managed, idle, clean (no uncommitted or
/// untracked non-ignored files), and its branch merged into `base`, or (only when `pushed_is_safe`) every commit
/// pushed to a remote. Read-only.
pub fn unsafe_reason(git: &SharedGit, root: &Path, path: &Path, branch: &str, base: &str, live: bool, pushed_is_safe: bool) -> Option<String> {
    unsafe_reason_in(git, root, path, branch, base, live, pushed_is_safe, None)
}

/// [`unsafe_reason`] that also accepts a worktree inside the worktree root (PATH-SCOPE-5).
#[allow(clippy::too_many_arguments)]
pub fn unsafe_reason_in(git: &SharedGit, root: &Path, path: &Path, branch: &str, base: &str, live: bool, pushed_is_safe: bool, worktree_root: Option<&Path>) -> Option<String> {
    if !is_managed_in(root, path, worktree_root) {
        return Some(format!("it is outside {}", root.join(WORKTREE_DIR).display()));
    }
    if live {
        return Some("a live session works in it".into());
    }
    if !is_merged(git, root, branch, base) && !(pushed_is_safe && is_pushed(git, root, branch)) {
        return Some(if pushed_is_safe {
            format!("branch '{branch}' is not merged into '{base}' and has commits not pushed to a remote")
        } else {
            format!("branch '{branch}' is not merged into '{base}'")
        });
    }
    if path.join(".git").exists() && is_dirty(git, path) {
        return Some("it has uncommitted changes".into());
    }
    None
}

/// `remove_if_merged` with the opt-in pushed rule. Only `git worktree remove` (no `--force`) and `prune`.
pub fn remove_if_safe(git: &SharedGit, root: &Path, path: &Path, branch: &str, base: &str, live: bool, pushed_is_safe: bool) -> Removal {
    remove_if_safe_in(git, root, path, branch, base, live, pushed_is_safe, None)
}

/// [`remove_if_safe`] that also manages a worktree inside the worktree root (PATH-SCOPE-5); the same safety rules.
#[allow(clippy::too_many_arguments)]
pub fn remove_if_safe_in(git: &SharedGit, root: &Path, path: &Path, branch: &str, base: &str, live: bool, pushed_is_safe: bool, worktree_root: Option<&Path>) -> Removal {
    if let Some(why) = unsafe_reason_in(git, root, path, branch, base, live, pushed_is_safe, worktree_root) {
        return Removal::Skipped(why);
    }
    let p = path.to_string_lossy().into_owned();
    let out = git::run(&**git, root, &["worktree", "remove", &p]);
    git::run(&**git, root, &["worktree", "prune"]);
    if out.ok() || !path.exists() {
        Removal::Removed
    } else {
        Removal::Skipped(format!("git worktree remove refused: {}", out.first_err_line()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_dirs_are_deleted_and_source_is_kept() {
        let root = std::env::temp_dir().join(format!("inf-bd-{}", std::process::id()));
        for d in ["rust/target/debug", "app/src-tauri/target/x", "rust/src"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("rust/target/debug/a.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(root.join("rust/src/lib.rs"), "x").unwrap();
        assert!(remove_build_dirs(&root).freed >= 1000);
        assert!(!root.join("rust/target").exists() && !root.join("app/src-tauri/target").exists());
        assert!(root.join("rust/src/lib.rs").exists());
        assert_eq!(remove_build_dirs(&root), BuildClean::default());
        let _ = std::fs::remove_dir_all(&root);
    }

    use crate::git::{GitCli, SystemGit};
    use std::sync::Arc;

    #[test]
    fn the_worktree_root_is_managed_but_never_a_drive_a_sibling_or_the_root_itself() {
        let (repo, wt) = (Path::new("C:/work/repo"), Path::new("C:/OS/Dev/work/worktrees"));
        assert!(is_managed_in(repo, &wt.join("repo/t1"), Some(wt)), "inside the worktree root");
        assert!(is_managed_in(repo, &repo.join(".worktrees/t1"), Some(wt)), "the legacy folder still counts");
        assert!(!is_managed_in(repo, &wt.join("repo/t1"), None), "no root, no new folder");
        assert!(!is_managed_in(repo, Path::new("C:/OS/Dev/work/other/t1"), Some(wt)), "a sibling");
        assert!(!is_managed_in(repo, wt, Some(wt)), "the root itself");
        assert!(!is_managed_in(repo, Path::new("C:/x/t1"), Some(Path::new("C:/"))), "a drive is never a root");
        assert!(!is_managed_in(repo, Path::new("C:/x/t1"), Some(Path::new("C:/x"))), "a top folder is never a root");
    }

    /// PATH-SCOPE-5 proof: a merged, clean ticket worktree cut in the worktree root is removed (git lists it, the rules are
    /// the same), an unmerged one there is kept, and a worktree in a third place is refused.
    #[test]
    fn a_worktree_in_the_worktree_root_is_swept_under_the_same_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, wt_root, elsewhere) = (tmp.path().join("repo"), tmp.path().join("os").join("worktrees"), tmp.path().join("elsewhere"));
        std::fs::create_dir_all(&repo).unwrap();
        let g = git();
        sh(&g, &repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        sh(&g, &repo, &["add", "."]);
        sh(&g, &repo, &["commit", "-q", "-m", "init"]);
        let mk = |dir: &Path, name: &str| {
            let p = dir.join(name);
            sh(&g, &repo, &["worktree", "add", "-q", "-b", name, &p.to_string_lossy()]);
            std::fs::write(p.join(format!("{name}.txt")), name).unwrap();
            sh(&g, &p, &["add", "."]);
            sh(&g, &p, &["commit", "-q", "-m", name]);
            p
        };
        let (merged, unmerged, stray) = (mk(&wt_root, "t-merged"), mk(&wt_root, "t-unmerged"), mk(&elsewhere, "t-stray"));
        for b in ["t-merged", "t-stray"] {
            sh(&g, &repo, &["merge", "-q", "--no-ff", "-m", b, b]);
        }
        let git: SharedGit = Arc::new(g);
        let w = Some(wt_root.as_path());
        assert!(list(&git, &repo).iter().any(|l| l.path.ends_with("t-merged")), "git lists the worktree in the new root");
        assert!(matches!(remove_if_safe_in(&git, &repo, &unmerged, "t-unmerged", "main", false, false, w), Removal::Skipped(s) if s.contains("not merged")));
        assert!(matches!(remove_if_safe_in(&git, &repo, &stray, "t-stray", "main", false, false, w), Removal::Skipped(s) if s.contains("outside")));
        assert!(matches!(remove_if_safe_in(&git, &repo, &merged, "t-merged", "main", true, false, w), Removal::Skipped(s) if s.contains("live")));
        assert_eq!(remove_if_safe_in(&git, &repo, &merged, "t-merged", "main", false, false, w), Removal::Removed);
        assert!(!merged.exists() && unmerged.exists() && stray.exists());
        assert!(git::resolve_commit(&*git, &repo, "refs/heads/t-merged").is_some(), "the branch is the archive");
    }

    fn git() -> SystemGit {
        let mut g = SystemGit::new();
        for (k, v) in [("GIT_AUTHOR_NAME", "T"), ("GIT_AUTHOR_EMAIL", "t@e.x"), ("GIT_COMMITTER_NAME", "T"), ("GIT_COMMITTER_EMAIL", "t@e.x"), ("GIT_CONFIG_NOSYSTEM", "1")] {
            g.extra_env.push((k.into(), v.into()));
        }
        g
    }

    fn sh(g: &SystemGit, dir: &Path, args: &[&str]) {
        let r = g.run(dir, args).unwrap();
        assert!(r.ok(), "git {args:?}: {}", r.err());
    }

    #[test]
    fn removes_only_a_merged_clean_idle_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let g = git();
        sh(&g, &repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        sh(&g, &repo, &["add", "."]);
        sh(&g, &repo, &["commit", "-q", "-m", "init"]);
        let mk = |name: &str| {
            let p = repo.join(".worktrees").join(name);
            sh(&g, &repo, &["worktree", "add", "-q", "-b", name, &p.to_string_lossy()]);
            std::fs::write(p.join(format!("{name}.txt")), name).unwrap();
            sh(&g, &p, &["add", "."]);
            sh(&g, &p, &["commit", "-q", "-m", name]);
            p
        };
        let (merged, unmerged, dirty, live) = (mk("t-merged"), mk("t-unmerged"), mk("t-dirty"), mk("t-live"));
        for b in ["t-merged", "t-dirty", "t-live"] {
            sh(&g, &repo, &["merge", "-q", "--no-ff", "-m", b, b]);
        }
        std::fs::write(dirty.join("scratch.txt"), "uncommitted").unwrap();
        let git: SharedGit = Arc::new(g);

        assert_eq!(list(&git, &repo).len(), 4);
        let e = inspect(&git, &repo, "main", &Listed { path: dirty.clone(), branch: Some("t-dirty".into()) }, true);
        assert!(e.merged && e.dirty && e.size_bytes > 0);

        assert!(matches!(remove_if_merged(&git, &repo, &unmerged, "t-unmerged", "main", false), Removal::Skipped(s) if s.contains("not merged")));
        assert!(matches!(remove_if_merged(&git, &repo, &dirty, "t-dirty", "main", false), Removal::Skipped(s) if s.contains("uncommitted")));
        assert!(matches!(remove_if_merged(&git, &repo, &live, "t-live", "main", true), Removal::Skipped(s) if s.contains("live")));
        assert!(unmerged.exists() && dirty.exists() && live.exists());

        assert_eq!(remove_if_merged(&git, &repo, &merged, "t-merged", "main", false), Removal::Removed);
        assert!(!merged.exists());
        // The branch is kept: it is the archive.
        assert!(git::resolve_commit(&*git, &repo, "refs/heads/t-merged").is_some());
        assert_eq!(list(&git, &repo).len(), 3);
    }

    /// WT-CLEAN-1 repro: a ticket of an epic based on `trunk` while the project's base is an old branch. The sweep
    /// used the project base, so the merged worktree was never removed; with `ticket_base` it is.
    #[test]
    fn a_ticket_is_merged_against_its_epic_base_not_the_project_base() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let g = git();
        sh(&g, &repo, &["init", "-q", "-b", "old"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        sh(&g, &repo, &["add", "."]);
        sh(&g, &repo, &["commit", "-q", "-m", "init"]);
        sh(&g, &repo, &["branch", "trunk"]);
        let p = repo.join(WORKTREE_DIR).join("t1");
        sh(&g, &repo, &["worktree", "add", "-q", "-b", "ticket/t1", &p.to_string_lossy(), "trunk"]);
        std::fs::write(p.join("t1.txt"), "t1").unwrap();
        sh(&g, &p, &["add", "."]);
        sh(&g, &p, &["commit", "-q", "-m", "t1"]);
        sh(&g, &repo, &["update-ref", "refs/heads/trunk", "ticket/t1"]);
        let git: SharedGit = Arc::new(g);
        let base = ticket_base(Some("trunk".into()), Some("old".into()));
        assert_eq!(base, "trunk");
        assert_eq!(ticket_base(Some(" ".into()), None), "HEAD");
        assert!(matches!(remove_if_merged(&git, &repo, &p, "ticket/t1", "old", false), Removal::Skipped(s) if s.contains("not merged")));
        assert_eq!(remove_if_merged(&git, &repo, &p, "ticket/t1", &base, false), Removal::Removed);
        assert!(!p.exists());
    }

    /// The safety cases: dirty, untracked, unpushed, merged, pushed-not-merged (opt-in only), outside the folder.
    #[test]
    fn never_removes_work_that_would_be_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, remote) = (tmp.path().join("repo"), tmp.path().join("remote.git"));
        std::fs::create_dir_all(&repo).unwrap();
        let g = git();
        sh(&g, tmp.path(), &["init", "-q", "--bare", &remote.to_string_lossy()]);
        sh(&g, &repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        sh(&g, &repo, &["add", "."]);
        sh(&g, &repo, &["commit", "-q", "-m", "init"]);
        sh(&g, &repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
        let mk = |name: &str, under: &Path| {
            let p = under.join(name);
            sh(&g, &repo, &["worktree", "add", "-q", "-b", name, &p.to_string_lossy()]);
            std::fs::write(p.join(format!("{name}.txt")), name).unwrap();
            sh(&g, &p, &["add", "."]);
            sh(&g, &p, &["commit", "-q", "-m", name]);
            p
        };
        let wt = repo.join(WORKTREE_DIR);
        let dirty = mk("dirty", &wt);
        let untracked = mk("untracked", &wt);
        let unpushed = mk("unpushed", &wt);
        let merged = mk("merged", &wt);
        let pushed = mk("pushed", &wt);
        let ignored = mk("ignored", &wt);
        let outside = mk("outside", tmp.path());
        for b in ["dirty", "untracked", "merged", "ignored", "outside"] {
            sh(&g, &repo, &["merge", "-q", "--no-ff", "-m", b, b]);
        }
        sh(&g, &repo, &["push", "-q", "origin", "pushed"]);
        std::fs::write(dirty.join("dirty.txt"), "edited").unwrap(); // a tracked file changed
        std::fs::write(untracked.join("new.txt"), "untracked").unwrap();
        std::fs::create_dir_all(ignored.join("target")).unwrap();
        std::fs::write(ignored.join("target/out.bin"), "build").unwrap();
        let git: SharedGit = Arc::new(g);
        for pushed_ok in [false, true] {
            assert!(matches!(remove_if_safe(&git, &repo, &dirty, "dirty", "main", false, pushed_ok), Removal::Skipped(s) if s.contains("uncommitted")));
            assert!(matches!(remove_if_safe(&git, &repo, &untracked, "untracked", "main", false, pushed_ok), Removal::Skipped(s) if s.contains("uncommitted")));
            assert!(matches!(remove_if_safe(&git, &repo, &unpushed, "unpushed", "main", false, pushed_ok), Removal::Skipped(s) if s.contains("not merged")));
            assert!(matches!(remove_if_safe(&git, &repo, &outside, "outside", "main", false, pushed_ok), Removal::Skipped(s) if s.contains("outside")));
            assert!(matches!(remove_if_safe(&git, &repo, &repo, "main", "main", false, pushed_ok), Removal::Skipped(s) if s.contains("outside")));
        }
        // Pushed but not merged: kept by default, removed only with the opt-in rule (the branch stays).
        assert!(matches!(remove_if_safe(&git, &repo, &pushed, "pushed", "main", false, false), Removal::Skipped(s) if s.contains("not merged")));
        assert_eq!(remove_if_safe(&git, &repo, &pushed, "pushed", "main", false, true), Removal::Removed);
        assert!(!pushed.exists() && git::resolve_commit(&*git, &repo, "refs/heads/pushed").is_some());
        // Merged and clean (ignored build output does not count as work): removed.
        assert_eq!(remove_if_safe(&git, &repo, &merged, "merged", "main", false, false), Removal::Removed);
        assert_eq!(remove_if_safe(&git, &repo, &ignored, "ignored", "main", false, false), Removal::Removed);
        assert!(dirty.join("dirty.txt").exists() && untracked.join("new.txt").exists() && unpushed.exists() && outside.exists() && repo.exists());
    }
}
