// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! PATH-SCOPE-4: where a ticket's NEW worktree is cut. The `paths.worktreeRoot` setting (per computer); unset, a folder
//! under the OS files root (`INFANTRY_OS_FILES_ROOT`, set by the launcher). With neither the daemon guesses nothing and
//! keeps the legacy `<repo>/.worktrees` folder. A worktree that already exists is never moved: only a new cut, or a
//! re-attach of one whose folder is gone, reads this.
use std::path::PathBuf;

use super::prompter::{OS_ROOT_ENV, WORKTREE_ROOT_KEY};
use super::settings::SettingsUnit;

/// Where the default root sits under the OS files root.
pub const DEFAULT_UNDER_OS_ROOT: [&str; 3] = ["Dev", "work", "worktrees"];

/// The setting when set (and absolute), else `<OS root>/Dev/work/worktrees`, else None (legacy folder).
pub fn resolve(setting: Option<&str>, os_root: Option<&str>) -> Option<PathBuf> {
    let clean = |v: Option<&str>| v.map(str::trim).filter(|s| !s.is_empty() && crate::build_root::segments(s).is_some()).map(String::from);
    clean(setting).map(PathBuf::from).or_else(|| clean(os_root).map(|o| DEFAULT_UNDER_OS_ROOT.iter().fold(PathBuf::from(o), |p, s| p.join(s))))
}

/// The live root: read at each call so a changed setting applies to the next cut.
pub fn live(settings: &SettingsUnit) -> Option<PathBuf> {
    let set = settings.app(WORKTREE_ROOT_KEY).and_then(|v| v.as_str().map(String::from));
    resolve(set.as_deref(), crate::auth::env(OS_ROOT_ENV).as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_wins_then_the_os_root_then_nothing() {
        assert_eq!(resolve(Some("E:/wt"), Some("C:/OS")), Some(PathBuf::from("E:/wt")));
        assert_eq!(resolve(None, Some("C:/OS")), Some(PathBuf::from("C:/OS").join("Dev").join("work").join("worktrees")));
        assert_eq!(resolve(Some("  "), Some("C:/OS")), Some(PathBuf::from("C:/OS").join("Dev").join("work").join("worktrees")));
        assert_eq!(resolve(Some("relative/dir"), None), None, "a relative folder is not a root");
        assert_eq!(resolve(None, None), None, "nothing is guessed");
    }
}
