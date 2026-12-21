// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! SESSION-PROJECT-1: a session always belongs to a project. One rule, decided in the daemon, the same for every way
//! of starting (page, CLI, MCP, scripts, triggers) and every provider. In order:
//! given explicitly > the ticket's > the starter session's > the project open in the starting page > the project whose
//! folder contains the working folder.

use std::path::Path;

/// What the daemon asks the rest of the app: a ticket's project, and the registered projects' folders.
pub trait ProjectLookup: Send + Sync {
    /// The project a ticket belongs to (None = unknown ticket or no project).
    fn ticket_project(&self, ticket_id: &str) -> Option<String>;
    /// (project id, project folder) of every project that names a folder.
    fn project_dirs(&self) -> Vec<(String, String)>;
}

/// Every candidate, as the caller found it; blanks count as absent.
#[derive(Debug, Default, Clone)]
pub struct Candidates<'a> {
    pub explicit: Option<&'a str>,
    pub ticket: Option<&'a str>,
    pub starter: Option<&'a str>,
    pub open_in_page: Option<&'a str>,
}

fn pick(v: Option<&str>) -> Option<String> {
    v.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn norm(p: &str) -> String {
    p.trim().replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// The project whose folder contains `cwd`; the deepest folder wins, a tie (or no folder) is ambiguous = None.
pub fn project_of_dir(dirs: &[(String, String)], cwd: &str) -> Option<String> {
    let c = norm(cwd);
    if c.is_empty() {
        return None;
    }
    let mut best: Option<(usize, &str)> = None;
    let mut tie = false;
    for (id, d) in dirs {
        let d = norm(d);
        if d.is_empty() || !(c == d || c.starts_with(&format!("{d}/"))) {
            continue;
        }
        match best {
            Some((n, other)) if n == d.len() => tie = tie || other != id,
            Some((n, _)) if n > d.len() => {}
            _ => {
                best = Some((d.len(), id));
                tie = false;
            }
        }
    }
    if tie { None } else { best.map(|(_, id)| id.to_string()) }
}

/// The project a new session or ticket gets.
pub fn resolve(c: &Candidates, lookup: Option<&dyn ProjectLookup>, cwd: Option<&Path>) -> Option<String> {
    pick(c.explicit)
        .or_else(|| pick(c.ticket))
        .or_else(|| pick(c.starter))
        .or_else(|| pick(c.open_in_page))
        .or_else(|| project_of_dir(&lookup?.project_dirs(), &cwd?.to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct L;
    impl ProjectLookup for L {
        fn ticket_project(&self, _: &str) -> Option<String> {
            None
        }
        fn project_dirs(&self) -> Vec<(String, String)> {
            vec![("outer".into(), "C:\\work\\a".into()), ("inner".into(), "C:/work/a/b".into()), ("other".into(), "C:/work/c".into())]
        }
    }

    #[test]
    fn explicit_beats_everything() {
        let c = Candidates { explicit: Some("e"), ticket: Some("t"), starter: Some("s"), open_in_page: Some("o") };
        assert_eq!(resolve(&c, Some(&L), Some(Path::new("C:/work/c"))).as_deref(), Some("e"));
    }

    #[test]
    fn order_is_ticket_starter_page_folder() {
        let mut c = Candidates { explicit: None, ticket: Some("t"), starter: Some("s"), open_in_page: Some("o") };
        assert_eq!(resolve(&c, Some(&L), None).as_deref(), Some("t"));
        c.ticket = None;
        assert_eq!(resolve(&c, Some(&L), None).as_deref(), Some("s"));
        c.starter = Some("  ");
        assert_eq!(resolve(&c, Some(&L), None).as_deref(), Some("o"));
        c.open_in_page = None;
        assert_eq!(resolve(&c, Some(&L), Some(Path::new("C:/work/c/x"))).as_deref(), Some("other"));
    }

    #[test]
    fn folder_rule_takes_the_deepest_project_and_skips_the_ambiguous() {
        assert_eq!(project_of_dir(&L.project_dirs(), "c:\\Work\\a\\b\\src").as_deref(), Some("inner"));
        assert_eq!(project_of_dir(&L.project_dirs(), "C:/work/a/z").as_deref(), Some("outer"));
        assert_eq!(project_of_dir(&L.project_dirs(), "C:/work/ab"), None);
        let twin = vec![("x".to_string(), "C:/w".to_string()), ("y".to_string(), "C:/w".to_string())];
        assert_eq!(project_of_dir(&twin, "C:/w/q"), None);
    }

    #[test]
    fn nothing_found_is_none() {
        assert_eq!(resolve(&Candidates::default(), Some(&L), Some(Path::new("D:/elsewhere"))), None);
    }
}
