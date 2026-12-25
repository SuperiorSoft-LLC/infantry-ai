// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! WORK-ENV-1: every session and run command the daemon launches gets its temp and build-output folders inside the OS files
//! folder, however the daemon itself was started (so agents never write to the launching user's AppData temp).
//!
//! The folder is `<build root>/tmp` for `TEMP`, `TMP` and `TMPDIR`, and `<build root>/cargo-target` for `CARGO_TARGET_DIR`.
//! The build root is ONE setting, `paths.buildRoot`; blank = derived from the OS files folder: `BATTALION_FILES_DIR` (the
//! OS names it) else `<home>/BattalionOS Files` when that folder exists, then `Dev/work/build-root` inside it. Outside the
//! OS (no such folder) nothing is set and the process env is left as it was. Only the child's env changes: the daemon
//! never writes a user or machine environment variable.
use std::path::{Path, PathBuf};

/// The app setting that names the build root (blank or absent = derived from the OS files folder).
pub const ROOT_KEY: &str = "paths.buildRoot";
/// The variable the OS may set to name its files folder.
pub const FILES_ENV: &str = "BATTALION_FILES_DIR";
/// The OS files folder's name under the user's home, used when the OS does not name it.
const FILES_DIR_NAME: &str = "BattalionOS Files";
/// The build root inside the OS files folder.
const BUILD_ROOT_SUB: [&str; 3] = ["Dev", "work", "build-root"];
/// Folders under the build root.
const TMP_SUB: &str = "tmp";
const TARGET_SUB: &str = "cargo-target";

/// The build root: the setting when set, else inside the OS files folder; None = not in the OS (set nothing).
pub fn resolve_root(setting: Option<&str>, get: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).map(PathBuf::from);
    if let Some(r) = set(setting.map(str::to_string)) {
        return Some(r);
    }
    let files = set(get(FILES_ENV)).or_else(|| {
        let home = set(get("USERPROFILE")).or_else(|| set(get("HOME")))?;
        Some(home.join(FILES_DIR_NAME)).filter(|p| p.is_dir())
    })?;
    Some(BUILD_ROOT_SUB.iter().fold(files, |p, s| p.join(s)))
}

/// The variables for a child, under [root]. Makes the two folders (a failure is logged and leaves the child's env as it was).
pub fn vars(root: &Path) -> Vec<(String, String)> {
    let (tmp, target) = (root.join(TMP_SUB), root.join(TARGET_SUB));
    for d in [&tmp, &target] {
        if let Err(e) = std::fs::create_dir_all(d) {
            eprintln!("[infantry] work env: cannot make {}: {e}", d.display());
            return Vec::new();
        }
    }
    let t = tmp.display().to_string();
    vec![("TEMP".into(), t.clone()), ("TMP".into(), t.clone()), ("TMPDIR".into(), t), ("CARGO_TARGET_DIR".into(), target.display().to_string())]
}

/// Puts [extra] into [env], replacing a same-named entry (names compare without case: Windows).
pub fn merge(env: &mut Vec<(String, String)>, extra: Vec<(String, String)>) {
    env.retain(|(k, _)| !extra.iter().any(|(ek, _)| ek.eq_ignore_ascii_case(k)));
    env.extend(extra);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("infantry-workenv-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_setting_wins_over_the_os_folder() {
        let get = |k: &str| (k == FILES_ENV).then(|| "C:/os".to_string());
        assert_eq!(resolve_root(Some(" D:/x "), &get), Some(PathBuf::from("D:/x")));
    }

    #[test]
    fn blank_setting_derives_from_the_os_files_folder() {
        let get = |k: &str| (k == FILES_ENV).then(|| "C:/os".to_string());
        assert_eq!(resolve_root(Some("  "), &get), Some(Path::new("C:/os").join("Dev").join("work").join("build-root")));
        assert_eq!(resolve_root(None, &get), resolve_root(Some(""), &get));
    }

    #[test]
    fn home_files_folder_is_used_only_when_it_exists() {
        let home = tmp("home");
        let get = |k: &str| (k == "USERPROFILE").then(|| home.display().to_string());
        assert_eq!(resolve_root(None, &get), None);
        std::fs::create_dir_all(home.join(FILES_DIR_NAME)).unwrap();
        assert_eq!(resolve_root(None, &get), Some(home.join(FILES_DIR_NAME).join("Dev").join("work").join("build-root")));
    }

    #[test]
    fn vars_make_the_folders_and_name_all_four_variables() {
        let root = tmp("vars");
        let v = vars(&root);
        let get = |n: &str| v.iter().find(|(k, _)| k == n).map(|(_, x)| x.clone()).unwrap();
        assert_eq!(get("TEMP"), root.join("tmp").display().to_string());
        assert_eq!(get("TMP"), get("TMPDIR"));
        assert_eq!(get("CARGO_TARGET_DIR"), root.join("cargo-target").display().to_string());
        assert!(root.join("tmp").is_dir() && root.join("cargo-target").is_dir());
    }

    #[test]
    fn merge_replaces_inherited_names_without_case() {
        let mut env = vec![("Temp".to_string(), "C:/appdata".to_string()), ("KEEP".into(), "1".into())];
        merge(&mut env, vec![("TEMP".into(), "C:/os/tmp".into())]);
        assert_eq!(env, vec![("KEEP".to_string(), "1".to_string()), ("TEMP".to_string(), "C:/os/tmp".to_string())]);
    }
}
