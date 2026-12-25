// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! PATH-SCOPE-4: where a ticket's NEW worktree is cut. The `paths.worktreeRoot` setting (per computer); unset, a folder
//! under the OS files root (`INFANTRY_OS_FILES_ROOT`, set by the launcher). With neither the daemon guesses nothing and
//! keeps the legacy `<repo>/.worktrees` folder. A worktree that already exists is never moved: only a new cut, or a
//! re-attach of one whose folder is gone, reads this.
use std::path::PathBuf;

use super::prompter::WORKTREE_ROOT_KEY;
use super::settings::SettingsUnit;

/// Where the default root sits under the OS files root.
pub const DEFAULT_UNDER_OS_ROOT: [&str; 3] = ["Dev", "work", "worktrees"];

/// The setting when set (and absolute), else `<OS root>/Dev/work/worktrees`, else None (legacy folder).
pub fn resolve(setting: Option<&str>, os_root: Option<&str>) -> Option<PathBuf> {
    let clean = |v: Option<&str>| v.map(str::trim).filter(|s| !s.is_empty() && crate::build_root::segments(s).is_some()).map(String::from);
    clean(setting).map(PathBuf::from).or_else(|| clean(os_root).map(|o| DEFAULT_UNDER_OS_ROOT.iter().fold(PathBuf::from(o), |p, s| p.join(s))))
}

/// PATH-SCOPE-5: the folders the guard allows by themselves: the OS files root (projects live inside it), the worktree
/// root, and, only when the owner switched the migration setting on, every project's own folder. A project outside the
/// OS root is NOT allowed otherwise.
pub fn guard_roots(os_root: Option<&str>, worktree_root: Option<&std::path::Path>, projects: &[String], legacy_projects: bool) -> Vec<String> {
    let mut v: Vec<String> = os_root.into_iter().map(String::from).collect();
    v.extend(worktree_root.map(|p| p.to_string_lossy().into_owned()));
    if legacy_projects {
        v.extend(projects.iter().cloned());
    }
    v.into_iter().map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).collect()
}

/// The live root: read at each call so a changed setting applies to the next cut.
pub fn live(settings: &SettingsUnit) -> Option<PathBuf> {
    let set = settings.app(WORKTREE_ROOT_KEY).and_then(|v| v.as_str().map(String::from));
    resolve(set.as_deref(), crate::build_root::os_files_root().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_outside_the_os_root_is_not_allowed_unless_the_owner_migrates() {
        let projects = vec!["F:/proj-a".to_string(), "C:/OS/Dev/proj-b".to_string()];
        let wt = PathBuf::from("C:/OS/Dev/work/worktrees");
        let off = guard_roots(Some("C:/OS"), Some(&wt), &projects, false);
        assert!(!off.iter().any(|r| r.contains("proj-a")), "{off:?}");
        let on = guard_roots(Some("C:/OS"), Some(&wt), &projects, true);
        assert!(on.iter().any(|r| r == "F:/proj-a"));
        assert!(guard_roots(None, None, &projects, false).is_empty(), "nothing known, nothing allowed");
    }

    #[test]
    fn the_setting_wins_then_the_os_root_then_nothing() {
        assert_eq!(resolve(Some("E:/wt"), Some("C:/OS")), Some(PathBuf::from("E:/wt")));
        assert_eq!(resolve(None, Some("C:/OS")), Some(PathBuf::from("C:/OS").join(DEFAULT_UNDER_OS_ROOT.join("/"))));
        assert_eq!(resolve(Some("  "), Some("C:/OS")), Some(PathBuf::from("C:/OS").join(DEFAULT_UNDER_OS_ROOT.join("/"))));
        assert_eq!(resolve(Some("relative/dir"), None), None, "a relative folder is not a root");
        assert_eq!(resolve(None, None), None, "nothing is guessed");
    }
}
