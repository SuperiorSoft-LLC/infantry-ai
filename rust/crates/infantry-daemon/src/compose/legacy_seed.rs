// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! 0.9.2: the one-time switch for an updated install. Tickets that began before the folder guard keep their worktrees in
//! `<repo>/.worktrees`, outside the OS files folder. So the FIRST start of this version on an install that already has projects
//! turns `paths.legacyProjectFolders` on, once, and says so in the log. It is an ordinary setting: visible in Settings, and the
//! owner turns it off after migrating (a marker file keeps the daemon from turning it on again). A fresh install is not touched.
use super::prompter::LEGACY_PROJECTS_KEY;
use super::settings::SettingsUnit;
use std::path::Path;

/// The marker the seed leaves in the state folder.
pub const MARKER: &str = "legacy-folders-seeded-0.9.2";

/// Whether to seed: not seeded before, the owner has not set the switch either way, and the install already has projects.
pub fn should_seed(marker_exists: bool, switch_set: bool, has_projects: bool) -> bool {
    !marker_exists && !switch_set && has_projects
}

/// Runs the seed; returns whether it turned the switch on.
pub fn seed(settings: &SettingsUnit, state_dir: &Path, has_projects: bool) -> bool {
    let marker = state_dir.join(MARKER);
    let on = should_seed(marker.exists(), settings.app(LEGACY_PROJECTS_KEY).is_some(), has_projects);
    if on {
        match settings.set(LEGACY_PROJECTS_KEY, Some(&serde_json::json!(true)), &serde_json::json!({})) {
            Ok(()) => infantry_core::ilog!(info, "[infantry] 0.9.2 update: {LEGACY_PROJECTS_KEY} turned ON once so running tickets in <repo>/.worktrees keep working; turn it off in Settings after migrating"),
            Err(e) => {
                infantry_core::ilog!(warn, "[infantry] 0.9.2 update: could not turn {LEGACY_PROJECTS_KEY} on: {e}");
                return false;
            }
        }
    }
    if !marker.exists() {
        let _ = std::fs::write(&marker, "done\n");
    }
    on
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seeds_once_only_on_an_install_with_projects_and_never_over_the_owner() {
        assert!(should_seed(false, false, true));
        assert!(!should_seed(true, false, true), "seeded before: the owner turned it off, it stays off");
        assert!(!should_seed(false, true, true), "the owner already chose");
        assert!(!should_seed(false, false, false), "a fresh install is not touched");
    }
}
