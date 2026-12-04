// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! PATHS-ONE-1: the one default state dir of the Rust daemon and its CLI, so every reader resolves the same folder.
//!
//! `%LOCALAPPDATA%\SuperiorSoft\InfantryAI-Rust` when `LOCALAPPDATA` is set (Windows), else `<home>/.infantry-rust`,
//! where home is `USERPROFILE`, else `HOME`, else `.`. The environment is passed in, so both platforms are testable.
use std::path::PathBuf;

/// The state dir's path under the local app-data root.
pub const STATE_SUBDIR: [&str; 2] = ["SuperiorSoft", "InfantryAI-Rust"];
/// The state dir's name under the home when there is no local app-data root.
pub const HOME_STATE_DIR: &str = ".infantry-rust";

fn set(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    env(name).filter(|v| !v.trim().is_empty())
}

/// The user's home as the state dir sees it: `USERPROFILE`, else `HOME`, else `.`.
pub fn home(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    set(env, "USERPROFILE").or_else(|| set(env, "HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// The default state dir (no `INFANTRY_STATE_DIR` override is read here).
pub fn default_state_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    match set(env, "LOCALAPPDATA") {
        Some(l) => STATE_SUBDIR.iter().fold(PathBuf::from(l), |p, s| p.join(s)),
        None => home(env).join(HOME_STATE_DIR),
    }
}

/// [`default_state_dir`] of this process's environment.
pub fn default_state_dir_here() -> PathBuf {
    default_state_dir(&|k| std::env::var(k).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn windows_uses_local_app_data() {
        let e = env(&[("LOCALAPPDATA", r"C:\Users\a\AppData\Local"), ("USERPROFILE", r"C:\Users\a")]);
        assert_eq!(default_state_dir(&e), PathBuf::from(r"C:\Users\a\AppData\Local").join("SuperiorSoft").join("InfantryAI-Rust"));
    }

    #[test]
    fn linux_uses_home() {
        assert_eq!(default_state_dir(&env(&[("HOME", "/home/a")])), PathBuf::from("/home/a").join(".infantry-rust"));
        // USERPROFILE wins over HOME (Windows without LOCALAPPDATA); blank values count as unset.
        assert_eq!(default_state_dir(&env(&[("LOCALAPPDATA", " "), ("USERPROFILE", "/u"), ("HOME", "/h")])), PathBuf::from("/u").join(".infantry-rust"));
        assert_eq!(default_state_dir(&env(&[])), PathBuf::from(".").join(".infantry-rust"));
    }
}
