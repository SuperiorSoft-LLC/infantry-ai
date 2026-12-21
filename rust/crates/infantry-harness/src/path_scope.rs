// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! PATH-SCOPE-1: the place guard's decision, with no I/O. A list of ALLOWED FOLDERS (a setting, per computer) and a
//! switch ("Keep agents inside the allowed folders"). No folder name is built in: the caller passes the list.
//!
//! What it can judge for real: the file a write-type tool names (`file_path`, `notebook_path`) and the start folder
//! of a process. What it can only notice: absolute paths found inside a shell command line (a command cannot be
//! parsed safely, so [shell_paths] is a best-effort scan that feeds a report, never a block on its own).

use serde_json::Value;

/// The tools whose input names the file they write; any harness maps its own tool names onto these.
pub const WRITE_TOOLS: &[&str] = &["Write", "Edit", "MultiEdit", "NotebookEdit", "write", "edit"];
const PATH_KEYS: &[&str] = &["file_path", "notebook_path", "path", "filePath"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Held: the owner is asked (allow once / allow this folder for this ticket / deny).
    Outside(String),
}

#[derive(Debug, Clone)]
pub struct PathScope {
    pub enabled: bool,
    allowed: Vec<Vec<String>>,
}

/// Lexical normal form: forward slashes, lower case (Windows), `.` and `..` folded, no trailing slash.
pub fn normalize(path: &str, cwd: &str) -> Vec<String> {
    let p = path.trim().trim_matches('"').replace('\\', "/");
    let full = if is_absolute(&p) { p } else { format!("{}/{}", cwd.replace('\\', "/"), p) };
    let mut out: Vec<String> = Vec::new();
    for seg in full.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if out.len() > 1 {
                    out.pop();
                }
            }
            s => out.push(s.to_lowercase()),
        }
    }
    out
}

fn is_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/') || (b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic())
}

impl PathScope {
    pub fn new(enabled: bool, allowed: &[String]) -> Self {
        PathScope { enabled, allowed: allowed.iter().filter(|a| !a.trim().is_empty()).map(|a| normalize(a, "/")).collect() }
    }

    /// Is [path] (relative to [cwd]) inside an allowed folder (or the folder itself)?
    pub fn check(&self, path: &str, cwd: &str) -> Verdict {
        if !self.enabled {
            return Verdict::Allow;
        }
        let n = normalize(path, cwd);
        if self.allowed.iter().any(|a| !a.is_empty() && n.starts_with(a)) {
            Verdict::Allow
        } else {
            Verdict::Outside(path.trim().to_string())
        }
    }

    /// The outside paths a tool call would write: empty = go ahead.
    pub fn check_tool(&self, tool: &str, input: &Value, cwd: &str) -> Vec<String> {
        write_paths(tool, input)
            .into_iter()
            .filter_map(|p| match self.check(&p, cwd) {
                Verdict::Outside(p) => Some(p),
                Verdict::Allow => None,
            })
            .collect()
    }
}

/// The file paths a write-type tool call names.
pub fn write_paths(tool: &str, input: &Value) -> Vec<String> {
    if !WRITE_TOOLS.contains(&tool) {
        return Vec::new();
    }
    PATH_KEYS.iter().filter_map(|k| input.get(*k).and_then(Value::as_str)).map(str::to_string).collect()
}

/// Best-effort: absolute paths (`C:\x`, `D:/x`, `\\host\share`) written in a shell command. NOTICED only.
pub fn shell_paths(command: &str) -> Vec<String> {
    command
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '&' | '|' | '(' | ')' | '<' | '>'))
        .filter(|t| {
            let b = t.as_bytes();
            (b.len() >= 3 && b[1] == b':' && b[0].is_ascii_alphabetic() && (b[2] == b'\\' || b[2] == b'/')) || t.starts_with("\\\\")
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope() -> PathScope {
        PathScope::new(true, &["C:\\Work Files".to_string(), "C:/Users/me/repo".to_string()])
    }

    #[test]
    fn inside_allowed_and_case_and_slashes() {
        assert_eq!(scope().check("c:/work files/dev/a.txt", "C:\\x"), Verdict::Allow);
        assert_eq!(scope().check("C:\\Users\\me\\repo\\.worktrees\\t1\\f.rs", "C:\\x"), Verdict::Allow);
        assert_eq!(scope().check("C:\\Work Files", "C:\\x"), Verdict::Allow);
    }

    #[test]
    fn outside_and_sibling_prefix_and_dotdot() {
        assert_eq!(scope().check("D:\\ws-private\\a", "C:\\x"), Verdict::Outside("D:\\ws-private\\a".into()));
        assert!(matches!(scope().check("C:\\Work Files2\\a", "C:\\x"), Verdict::Outside(_)));
        assert!(matches!(scope().check("C:\\Work Files\\..\\evil.txt", "C:\\x"), Verdict::Outside(_)));
    }

    #[test]
    fn relative_path_resolves_against_cwd() {
        assert_eq!(scope().check("src/a.rs", "C:\\Work Files\\p"), Verdict::Allow);
        assert!(matches!(scope().check("..\\..\\a.rs", "C:\\Work Files\\p"), Verdict::Outside(_)));
    }

    #[test]
    fn switch_off_allows_everything_and_empty_list_denies_all() {
        assert_eq!(PathScope::new(false, &[]).check("D:\\x", "C:\\"), Verdict::Allow);
        assert!(matches!(PathScope::new(true, &[]).check("C:\\x", "C:\\"), Verdict::Outside(_)));
        assert!(matches!(PathScope::new(true, &["".into()]).check("C:\\x", "C:\\"), Verdict::Outside(_)));
    }

    #[test]
    fn tool_calls() {
        let s = scope();
        assert_eq!(s.check_tool("Write", &json!({"file_path": "D:\\x\\a"}), "C:\\Work Files"), vec!["D:\\x\\a"]);
        assert!(s.check_tool("Edit", &json!({"file_path": "a.rs"}), "C:\\Work Files").is_empty());
        assert!(s.check_tool("Read", &json!({"file_path": "D:\\x"}), "C:\\Work Files").is_empty());
        assert_eq!(s.check_tool("NotebookEdit", &json!({"notebook_path": "E:/n.ipynb"}), "C:\\").len(), 1);
    }

    #[test]
    fn shell_scan_is_best_effort() {
        assert_eq!(shell_paths("cd D:\\x && cargo build --target-dir \"E:/t\""), vec!["D:\\x", "E:/t"]);
        assert!(shell_paths("cargo build").is_empty());
    }
}
