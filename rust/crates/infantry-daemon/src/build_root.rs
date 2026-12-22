// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! BUILD-ROOT-1: every session's build, cache and temp folders live inside ONE owner-chosen folder (`paths.buildRoot`).
//!
//! The daemon puts `CARGO_TARGET_DIR`, `SCCACHE_DIR`, the npm and pnpm caches and `TMP`/`TEMP`/`TMPDIR` (a folder per
//! session) into the environment of every session it spawns on this machine, so no worker builds onto another drive or
//! into AppData. A value the session's own environment already sets INSIDE the root is kept; any other value (a `D:\`
//! folder, an AppData folder) is replaced.
//!
//! The root is the `paths.buildRoot` setting (per computer, owner-only write). Unset, it is `<OS files root>/Dev/work/build-root`,
//! where the OS files root is the `INFANTRY_OS_FILES_ROOT` variable (the PATH-SCOPE-2 seam). With neither, the daemon
//! refuses to guess a folder: [`resolve_root`] answers an error that says so, and the session starts without the override.
use std::path::{Path, PathBuf};

/// The setting that names the root.
pub const SETTING_KEY: &str = "paths.buildRoot";
/// The variable that names the OS files root (same name as PATH-SCOPE-2).
pub const OS_ROOT_ENV: &str = "INFANTRY_OS_FILES_ROOT";
/// PATH-SCOPE-5: what the OS itself gives when the launcher did not set [`OS_ROOT_ENV`] (an addition to the app contract).
pub const OS_ROOT_ENV_FROM_OS: &str = "BATTALION_FILES_ROOT";

/// PATH-SCOPE-5: THE OS files root every guard, build root and worktree root reads: `INFANTRY_OS_FILES_ROOT` (the launcher),
/// else `BATTALION_FILES_ROOT` (the OS). Never a built-in folder: with neither the answer is None and callers refuse.
pub fn os_files_root() -> Option<String> {
    crate::auth::env(OS_ROOT_ENV).or_else(|| std::env::var(OS_ROOT_ENV_FROM_OS).ok().filter(|v| !v.trim().is_empty()))
}

/// WALL-3: where the walled sessions' private copy of Git's msys runtime sits under the OS files root (inside the OS folder,
/// never AppData or %TEMP%). The wall marks it read and execute only.
pub const WALL_MSYS_UNDER_OS_ROOT: [&str; 3] = ["Dev", "work", "wall-msys"];

/// WALL-3: the private msys folder for `os_root` (None while the OS root is unset or not absolute: the fix stays off).
pub fn wall_msys_dir(os_root: Option<&str>) -> Option<PathBuf> {
    let o = os_root.map(str::trim).filter(|o| !o.is_empty() && std::path::Path::new(o).is_absolute())?;
    Some(WALL_MSYS_UNDER_OS_ROOT.iter().fold(PathBuf::from(o), |p, s| p.join(s)))
}

/// Where the default root sits under the OS files root.
pub const DEFAULT_UNDER_OS_ROOT: [&str; 3] = ["Dev", "work", "build-root"];

/// Shared by every session (one set of dependency artifacts; cargo locks it, so builds queue).
const SHARED: [(&str, &str); 4] =
    [("CARGO_TARGET_DIR", "cargo-target"), ("SCCACHE_DIR", "sccache"), ("npm_config_cache", "npm-cache"), ("npm_config_store_dir", "pnpm-store")];
/// One subfolder per session, so a session's temp files can be removed with it.
const PER_SESSION: [&str; 3] = ["TMP", "TEMP", "TMPDIR"];
const TMP_FOLDER: &str = "tmp";

/// The root: the setting when set, else `<OS files root>/Dev/work/build-root`; an error (nothing guessed) with neither.
pub fn resolve_root(setting: Option<&str>, os_root: Option<&str>) -> Result<PathBuf, String> {
    let clean = |v: Option<&str>| v.map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    if let Some(s) = clean(setting) {
        return if segments(&s).is_some() { Ok(PathBuf::from(s)) } else { Err(format!("{SETTING_KEY} must be an absolute folder, not `{s}`")) };
    }
    match clean(os_root) {
        Some(o) if segments(&o).is_some() => Ok(DEFAULT_UNDER_OS_ROOT.iter().fold(PathBuf::from(o), |p, s| p.join(s))),
        Some(o) => Err(format!("{OS_ROOT_ENV} must be an absolute folder, not `{o}`")),
        None => Err(format!("no build root: {SETTING_KEY} is not set and {OS_ROOT_ENV} is not set; not guessing a folder")),
    }
}

/// The lowercase segments of an absolute path (`\` = `/`, `.` dropped, `..` resolved); None for a relative path or one
/// that climbs above its top.
pub(crate) fn segments(path: &str) -> Option<Vec<String>> {
    let p = path.trim().replace('\\', "/");
    let drive = p.len() >= 3 && p.as_bytes()[1] == b':' && p.as_bytes()[2] == b'/' && p.as_bytes()[0].is_ascii_alphabetic();
    if !(drive || p.starts_with('/')) {
        return None;
    }
    let mut out: Vec<String> = Vec::new();
    for seg in p.split('/').filter(|s| !s.is_empty() && *s != ".") {
        if seg == ".." {
            out.pop()?;
        } else {
            out.push(seg.to_lowercase());
        }
    }
    Some(out)
}

/// True when `path` is the root or lies under it (lexical: `.`/`..` resolved, `\` = `/`, case-insensitive, absolute only).
pub fn is_inside(root: &Path, path: &str) -> bool {
    match (segments(&root.to_string_lossy()), segments(path)) {
        (Some(r), Some(p)) => p.len() >= r.len() && p[..r.len()] == r[..],
        _ => false,
    }
}

/// The first 8 characters of a ticket id (`ticket-6b539306` -> `6b539306`): the name of its folder in the build root.
pub fn ticket8(ticket_id: &str) -> String {
    let id = ticket_id.trim().trim_start_matches("ticket-");
    id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect()
}

fn clean_id(session_id: &str) -> String {
    session_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// BUILD-ROOT-2: the temp folder of a session. A ticket's sessions share `<root>/<ticket8>/tmp` (deleted with the ticket);
/// a session with no ticket keeps `<root>/tmp/<session>`.
pub fn tmp_for(root: &Path, session_id: &str, ticket_id: Option<&str>) -> PathBuf {
    match ticket_id.map(ticket8).filter(|t| !t.is_empty()) {
        Some(t) => root.join(t).join(TMP_FOLDER),
        None => root.join(TMP_FOLDER).join(clean_id(session_id)),
    }
}

/// Sets the build, cache and temp variables in `env` (a session's environment) for `session_id`; `inherited` reads the
/// daemon's own environment. A variable already set inside `root` (in `env`, else inherited) is kept.
pub fn apply(env: &mut Vec<(String, String)>, root: &Path, session_id: &str, inherited: &dyn Fn(&str) -> Option<String>) {
    apply_for(env, root, session_id, None, inherited)
}

/// [`apply`] for a session that works on `ticket_id`: its temp folder is the ticket's.
pub fn apply_for(env: &mut Vec<(String, String)>, root: &Path, session_id: &str, ticket_id: Option<&str>, inherited: &dyn Fn(&str) -> Option<String>) {
    let tmp = tmp_for(root, session_id, ticket_id);
    let shared = SHARED.iter().map(|(k, sub)| (*k, root.join(sub)));
    let own = PER_SESSION.iter().map(|k| (*k, tmp.clone()));
    for (name, default) in shared.chain(own) {
        let current = env.iter().rev().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone()).or_else(|| inherited(name));
        if current.as_deref().is_some_and(|v| is_inside(root, v)) {
            continue;
        }
        env.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        env.push((name.to_string(), default.to_string_lossy().into_owned()));
    }
}

/// Creates the folders [`apply`] points at (best effort: a build that cannot make its own folder fails loudly itself).
pub fn ensure_dirs(root: &Path, session_id: &str) {
    ensure_dirs_for(root, session_id, None);
}

/// Creates the folders and answers what BUILD-ROOT-2's manifest records: every folder made, as `(path, kind, ticket)`.
/// `shared` folders have no ticket (a ticket's cleanup never reaches them); the temp folder is `ticket-tmp` or `session-tmp`.
pub fn ensure_dirs_for(root: &Path, session_id: &str, ticket_id: Option<&str>) -> Vec<(PathBuf, &'static str, Option<String>)> {
    let tmp = tmp_for(root, session_id, ticket_id);
    let mut made = Vec::new();
    for d in SHARED.iter().map(|(_, sub)| root.join(sub)) {
        if std::fs::create_dir_all(&d).is_ok() {
            made.push((d, "shared", None));
        }
    }
    if std::fs::create_dir_all(&tmp).is_ok() {
        made.push(match ticket_id.filter(|t| !ticket8(t).is_empty()) {
            Some(t) => (tmp, "ticket-tmp", Some(t.to_string())),
            None => (tmp, "session-tmp", None),
        });
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
        env.iter().rev().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
    fn none(_: &str) -> Option<String> {
        None
    }
    const ROOT: &str = "C:/OS/Dev/work/build-root";

    #[test]
    fn the_wall_msys_folder_is_under_the_os_root_or_off() {
        let d = wall_msys_dir(Some("C:/os files")).unwrap();
        assert!(d.starts_with("C:/os files") && d.ends_with("wall-msys"), "{d:?}");
        assert!(wall_msys_dir(None).is_none() && wall_msys_dir(Some(" ")).is_none() && wall_msys_dir(Some("rel/dir")).is_none());
    }

    #[test]
    fn a_spawned_sessions_env_has_every_build_variable_inside_the_root() {
        let mut env = vec![("PATH".to_string(), "x".to_string())];
        apply(&mut env, Path::new(ROOT), "s1", &none);
        for k in ["CARGO_TARGET_DIR", "SCCACHE_DIR", "npm_config_cache", "npm_config_store_dir", "TMP", "TEMP", "TMPDIR"] {
            let v = get(&env, k).unwrap_or_else(|| panic!("{k} is not set"));
            assert!(is_inside(Path::new(ROOT), v), "{k}={v} is outside the root");
        }
        assert_eq!(get(&env, "PATH"), Some("x"), "other variables are left alone");
    }

    #[test]
    fn temp_is_a_folder_per_session() {
        let (mut a, mut b) = (vec![], vec![]);
        apply(&mut a, Path::new(ROOT), "s1", &none);
        apply(&mut b, Path::new(ROOT), "s2", &none);
        assert_ne!(get(&a, "TEMP"), get(&b, "TEMP"));
        assert!(get(&a, "TEMP").unwrap().ends_with("s1"));
        assert_eq!(get(&a, "CARGO_TARGET_DIR"), get(&b, "CARGO_TARGET_DIR"), "the cargo target is shared");
    }

    #[test]
    fn a_ticket_sessions_temp_is_the_tickets_folder_and_others_keep_the_session_folder() {
        let (mut a, mut b, mut c) = (vec![], vec![], vec![]);
        apply_for(&mut a, Path::new(ROOT), "s1", Some("ticket-6b539306"), &none);
        apply_for(&mut b, Path::new(ROOT), "s2", Some("ticket-6b539306"), &none);
        apply_for(&mut c, Path::new(ROOT), "s3", None, &none);
        assert_eq!(get(&a, "TEMP"), get(&b, "TEMP"), "a ticket's sessions share its folder");
        assert!(get(&a, "TEMP").unwrap().replace('\\', "/").ends_with("build-root/6b539306/tmp"), "{:?}", get(&a, "TEMP"));
        assert!(get(&c, "TEMP").unwrap().ends_with("s3"));
        assert_eq!(ticket8("ticket-6b539306"), "6b539306");
    }

    #[test]
    fn a_session_that_tries_d_drive_or_appdata_is_overridden() {
        let mut env = vec![
            ("CARGO_TARGET_DIR".to_string(), r"D:\cargo-target-4b".to_string()),
            ("Temp".to_string(), r"C:\Users\u\AppData\Local\Temp".to_string()),
            ("SCCACHE_DIR".to_string(), r"D:\cache".to_string()),
        ];
        apply(&mut env, Path::new(ROOT), "s1", &none);
        for k in ["CARGO_TARGET_DIR", "TEMP", "SCCACHE_DIR"] {
            assert!(is_inside(Path::new(ROOT), get(&env, k).unwrap()), "{k} still outside");
        }
        assert_eq!(env.iter().filter(|(n, _)| n.eq_ignore_ascii_case("temp")).count(), 1, "no duplicate TEMP under another case");
    }

    #[test]
    fn a_value_the_inherited_daemon_env_holds_outside_the_root_is_overridden() {
        let mut env = vec![];
        apply(&mut env, Path::new(ROOT), "s1", &|k| (k == "CARGO_TARGET_DIR").then(|| r"D:\x".to_string()));
        assert!(is_inside(Path::new(ROOT), get(&env, "CARGO_TARGET_DIR").unwrap()));
    }

    #[test]
    fn a_value_already_inside_the_root_is_kept() {
        let mine = format!("{ROOT}/my-own-target");
        let mut env = vec![("CARGO_TARGET_DIR".to_string(), mine.clone())];
        apply(&mut env, Path::new(ROOT), "s1", &none);
        assert_eq!(get(&env, "CARGO_TARGET_DIR"), Some(mine.as_str()));
    }

    #[test]
    fn dotdot_cannot_escape_the_root() {
        let r = Path::new(ROOT);
        assert!(!is_inside(r, &format!("{ROOT}/../elsewhere")));
        assert!(!is_inside(r, "C:/OS/Dev/work/build-root-evil"));
        assert!(!is_inside(r, "relative/path"));
        assert!(is_inside(r, r"c:\os\dev\work\BUILD-ROOT\a\b"));
        assert!(is_inside(r, ROOT));
    }

    #[test]
    fn root_comes_from_the_setting_else_the_os_files_root_and_never_a_guess() {
        assert_eq!(resolve_root(Some("E:/mine"), Some("C:/OS")).unwrap(), PathBuf::from("E:/mine"));
        assert_eq!(resolve_root(None, Some("C:/OS")).unwrap(), PathBuf::from("C:/OS").join("Dev").join("work").join("build-root"));
        assert_eq!(resolve_root(Some("  "), Some("C:/OS")).unwrap(), PathBuf::from("C:/OS").join("Dev").join("work").join("build-root"));
        let e = resolve_root(None, None).unwrap_err();
        assert!(e.contains(OS_ROOT_ENV) && e.contains(SETTING_KEY), "{e}");
        assert!(resolve_root(Some("relative"), None).is_err(), "a relative root is refused");
    }
}
