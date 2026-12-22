// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! WALL-1: the OS wall. Every hook-level guard (PATH-SCOPE-*) only sees the file-write tools and a start folder; a shell
//! command cannot be parsed safely. This crate makes the OPERATING SYSTEM refuse the write: the agent's process tree
//! runs at Low integrity (mandatory integrity control, "no write up"), and only the allowed folders carry the Low label
//! (see [grant]). Create, write, rename, overwrite and delete are all refused on every other NTFS object. A job object
//! kills the whole tree when the wall's owner goes away.
//!
//! No folder name is built in: the caller passes the allowed folders. The measured limits are in docs/wiki/WALL.md.
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::*;

/// Off Windows there is no wall yet: opening and closing a folder do nothing (see [wrap]).
#[cfg(not(windows))]
pub fn ensure_grant(_dir: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}
#[cfg(not(windows))]
pub fn is_granted(_dir: &std::path::Path) -> bool {
    false
}
#[cfg(not(windows))]
pub fn volume_has_acls(_path: &std::path::Path) -> bool {
    true
}
#[cfg(not(windows))]
pub fn revoke(_dir: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

/// How a process is confined (the shipped one is [Mode::Low]; the other was measured and stays for the owner's option).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Low integrity level: a Low token cannot write, rename or delete anything not labelled Low (every ordinary file is
    /// Medium). Only the folders the wall opens carry the label.
    Low,
    /// A Windows AppContainer: also refused on exFAT/FAT drives, but it cuts reads and the loopback network (the daemon).
    AppContainer,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "ac" | "appcontainer" => Some(Mode::AppContainer),
            "low" => Some(Mode::Low),
            _ => None,
        }
    }
}

/// The env the daemon sets to the private msys folder (WALL-3); [wrap] hands it to the wrapper as `--msys-dir`.
pub const MSYS_DIR_ENV: &str = "INFANTRY_WALL_MSYS_DIR";

/// The program and arguments that run `program args` inside the wall, allowed to write under `allow`: the wrapper first,
/// then `--allow DIR` for each folder, then `--` and the original command. Windows only: elsewhere the command is returned
/// as it is (the hook guard is that platform's only guard until a wall is built for it).
pub fn wrap(program: &str, args: &[String], allow: &[String]) -> std::io::Result<(String, Vec<String>)> {
    #[cfg(windows)]
    {
        let msys = std::env::var_os(MSYS_DIR_ENV).filter(|m| !m.is_empty()).map(|m| m.to_string_lossy().into_owned());
        Ok(wrap_with(&wrapper_path()?.to_string_lossy(), msys.as_deref(), program, args, allow))
    }
    #[cfg(not(windows))]
    {
        let _ = allow;
        Ok((program.to_string(), args.to_vec()))
    }
}

/// [wrap] with the wrapper and the private msys folder given (WALL-3: the daemon names the folder; the wrapper then runs
/// Git Bash from a copy of the runtime).
pub fn wrap_with(wrapper: &str, msys_dir: Option<&str>, program: &str, args: &[String], allow: &[String]) -> (String, Vec<String>) {
    let mut a: Vec<String> = Vec::new();
    for d in allow {
        a.push("--allow".into());
        a.push(d.replace('/', "\\"));
    }
    if let Some(m) = msys_dir {
        a.push("--msys-dir".into());
        a.push(m.replace('/', "\\"));
    }
    a.push("--".into());
    a.push(program.to_string());
    a.extend(args.iter().cloned());
    (wrapper.to_string(), a)
}

/// One argument as `CreateProcess` wants it on a command line (the rules of the MSVC runtime's `CommandLineToArgvW`).
pub fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '\n', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in a.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::quote_arg;

    #[test]
    fn arguments_are_quoted_the_way_the_runtime_reads_them_back() {
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg("two words"), "\"two words\"");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg("C:\\dir with space\\"), "\"C:\\dir with space\\\\\"");
    }
}
