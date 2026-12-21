// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! SUBTASKS-1: a ticket's steps are real subtasks. A subtask belongs to one ticket and has a position, a title, optional
//! text, a state (`open` | `done` | `blocked` | `waived`), a proof (required to mark it done) and a reason (a block or a
//! waive). A ticket that has subtasks closes only when every one is `done` or `waived` (the rules live in code: the
//! gate here, called from every path that moves a ticket to done). The numbered list in a description is the fallback
//! for tickets WITHOUT subtasks (`done_rule`), and is converted into subtasks by [`numbered_titles`].
//!
//! Stored in `infantry_board_subtasks`, plugin storage version 2 of module `Infantry_Board` (see `comments.rs`).
use std::sync::Arc;

use infantry_core::db::Db;
use infantry_orchestrator_api::OrchError;
use rusqlite::{params, Connection, Row};
use serde::{Deserialize, Serialize};

pub const OPEN: &str = "open";
pub const DONE: &str = "done";
pub const BLOCKED: &str = "blocked";
pub const WAIVED: &str = "waived";
pub const STATES: [&str; 4] = [OPEN, DONE, BLOCKED, WAIVED];
/// The named event every subtask change emits (hooks and the page): `ticketId`, `subtaskId`, `state`, `action`, `by`.
pub const EVENT: &str = infantry_orchestrator_api::hooks::SUBTASK_CHANGED;
/// The actions of [`crate::board::Board::subtask_act`].
pub const ACTIONS: [&str; 9] = ["list", "add", "add_many", "update", "done", "block", "waive", "reopen", "remove"];

/// The DDL, run by the board's storage migration (version 2).
pub const DDL: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS infantry_board_subtasks(id TEXT PRIMARY KEY, ticket_id TEXT NOT NULL, position INTEGER NOT NULL, \
     title TEXT NOT NULL, text TEXT NOT NULL DEFAULT '', state TEXT NOT NULL, proof TEXT, reason TEXT, changed_by TEXT NOT NULL DEFAULT '', \
     changed_at INTEGER NOT NULL, created_at INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS infantry_board_subtasks_ticket ON infantry_board_subtasks(ticket_id, position)",
];

/// One subtask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subtask {
    pub id: String,
    pub ticket_id: String,
    /// 1-based, dense: a removal renumbers the rest.
    pub position: i64,
    pub title: String,
    pub text: String,
    pub state: String,
    pub proof: Option<String>,
    /// The block reason (state blocked) or the waive reason (state waived).
    pub reason: Option<String>,
    pub changed_by: String,
    pub changed_at: i64,
    pub created_at: i64,
}

pub use infantry_orchestrator_api::dto::SubtaskInput;

/// One subtask request (`subtask_act` frame, and what the tools and the CLI build).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubtaskAct {
    pub ticket_id: String,
    pub action: String,
    /// Full id, a unique id prefix, or the 1-based position (`3` or `#3`).
    #[serde(default)]
    pub subtask_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub proof: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// `add_many` only: the subtasks to add, in order (all added in one transaction, or none).
    #[serde(default)]
    pub items: Vec<SubtaskInput>,
}

/// Who acts. `privileged` = the owner or the PM (no session, or role pm); a `session_id` alone is a worker.
#[derive(Debug, Clone, Default)]
pub struct SubtaskActor {
    pub label: String,
    pub session_id: Option<String>,
    pub privileged: bool,
}

impl SubtaskActor {
    pub fn owner() -> SubtaskActor {
        SubtaskActor { label: "owner".into(), session_id: None, privileged: true }
    }
}

// ---- the exact refusal wordings -----------------------------------------------------------------------------------

pub fn refuse_open(ticket_id: &str, open: &[Subtask]) -> String {
    let list = open.iter().map(|s| format!("#{} [{}] {} (id {})", s.position, s.state, s.title, short(&s.id))).collect::<Vec<_>>().join("; ");
    format!(
        "ticket {ticket_id} was NOT completed: it has {} subtask(s) not done: {list}. Mark each done with its proof (`infantry ticket subtask done {ticket_id} <n> --proof \"<proof>\"`), or block it with a reason (kind issue) and stop. Only the PM or the owner can waive one (`infantry ticket subtask waive`) or close with force. Your text was kept as an issue comment.",
        open.len()
    )
}

pub fn refuse_worker_move(ticket_id: &str, open: &[Subtask]) -> String {
    let list = open.iter().map(|s| format!("#{} [{}] {}", s.position, s.state, s.title)).collect::<Vec<_>>().join("; ");
    format!("ticket {ticket_id} was NOT moved to done: subtask(s) not done: {list}. A worker finishes the subtasks (each with proof); the ticket then closes itself.")
}

pub fn refuse_force(ticket_id: &str, open: &[Subtask]) -> String {
    let list = open.iter().map(|s| format!("#{} [{}] {}", s.position, s.state, s.title)).collect::<Vec<_>>().join("; ");
    format!("ticket {ticket_id} was NOT moved to done: subtask(s) not done: {list}. Finish or waive them, or repeat the move with force (`--force`, MCP force=true); a forced move is logged.")
}

pub const NEEDS_PROOF: &str = "marking a subtask done needs a proof: say what you ran or changed and what you saw (a commit, a test result, a command output)";
pub const NEEDS_REASON: &str = "this needs a reason";
pub const NOT_YOURS: &str = "a worker can change the subtasks of its own in_progress ticket only";
pub const ONLY_PM: &str = "only the PM or the owner can do this";

pub fn short(id: &str) -> String {
    id.chars().take(12).collect()
}

fn failed(e: impl std::fmt::Display) -> OrchError {
    OrchError::Failed(e.to_string())
}

fn subtask_of(r: &Row<'_>) -> rusqlite::Result<Subtask> {
    Ok(Subtask {
        id: r.get("id")?,
        ticket_id: r.get("ticket_id")?,
        position: r.get("position")?,
        title: r.get("title")?,
        text: r.get::<_, Option<String>>("text")?.unwrap_or_default(),
        state: r.get("state")?,
        proof: r.get("proof")?,
        reason: r.get("reason")?,
        changed_by: r.get("changed_by")?,
        changed_at: r.get("changed_at")?,
        created_at: r.get("created_at")?,
    })
}

fn list_conn(c: &Connection, ticket_id: &str) -> rusqlite::Result<Vec<Subtask>> {
    let mut st = c.prepare("SELECT * FROM infantry_board_subtasks WHERE ticket_id = ?1 ORDER BY position")?;
    let rows = st.query_map([ticket_id], subtask_of)?.collect::<rusqlite::Result<Vec<_>>>();
    rows
}

/// The store: plain rows; the permission rules sit in `Board::subtask_act`, the completion gate in [`gate`].
pub struct Subtasks {
    db: Arc<Db>,
}

impl Subtasks {
    pub fn new(db: Arc<Db>) -> Subtasks {
        Subtasks { db }
    }

    pub fn list(&self, ticket_id: &str) -> Result<Vec<Subtask>, OrchError> {
        self.db.read(|c| list_conn(c, ticket_id)).map_err(failed)
    }

    pub fn count(&self, ticket_id: &str) -> usize {
        self.db
            .read(|c| c.query_row("SELECT COUNT(*) FROM infantry_board_subtasks WHERE ticket_id = ?1", [ticket_id], |r| r.get::<_, i64>(0)))
            .map(|n| n as usize)
            .unwrap_or(0)
    }

    /// Appends one subtask (state open) at the end.
    pub fn add(&self, ticket_id: &str, title: &str, text: &str, by: &str, now: i64) -> Result<Subtask, OrchError> {
        let id = format!("sub-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let (t, tx, by) = (title.to_string(), text.to_string(), by.to_string());
        self.db
            .write(|c| {
                let tx_ = c.transaction()?;
                let pos: i64 = tx_.query_row("SELECT COALESCE(MAX(position), 0) + 1 FROM infantry_board_subtasks WHERE ticket_id = ?1", [ticket_id], |r| r.get(0))?;
                tx_.execute(
                    "INSERT INTO infantry_board_subtasks (id, ticket_id, position, title, text, state, proof, reason, changed_by, changed_at, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, 'open', NULL, NULL, ?6, ?7, ?7)",
                    params![id, ticket_id, pos, t, tx, by, now],
                )?;
                let s = tx_.query_row("SELECT * FROM infantry_board_subtasks WHERE id = ?1", [&id], subtask_of)?;
                tx_.commit()?;
                Ok(s)
            })
            .map_err(failed)
    }

    /// SUBTASKS-1B: appends several subtasks (state open) at the end in ONE transaction: all are added or none.
    pub fn add_many(&self, ticket_id: &str, items: &[(String, String)], by: &str, now: i64) -> Result<Vec<Subtask>, OrchError> {
        let by = by.to_string();
        self.db
            .write(|c| {
                let tx = c.transaction()?;
                let mut pos: i64 = tx.query_row("SELECT COALESCE(MAX(position), 0) FROM infantry_board_subtasks WHERE ticket_id = ?1", [ticket_id], |r| r.get(0))?;
                let mut out = Vec::with_capacity(items.len());
                for (title, text) in items {
                    pos += 1;
                    let id = format!("sub-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
                    tx.execute(
                        "INSERT INTO infantry_board_subtasks (id, ticket_id, position, title, text, state, proof, reason, changed_by, changed_at, created_at) \
                         VALUES (?1, ?2, ?3, ?4, ?5, 'open', NULL, NULL, ?6, ?7, ?7)",
                        params![id, ticket_id, pos, title, text, by, now],
                    )?;
                    out.push(tx.query_row("SELECT * FROM infantry_board_subtasks WHERE id = ?1", [&id], subtask_of)?);
                }
                tx.commit()?;
                Ok(out)
            })
            .map_err(failed)
    }

    /// Finds one by full id, unique id prefix, or 1-based position (`3`, `#3`).
    pub fn find(&self, ticket_id: &str, want: &str) -> Result<Subtask, OrchError> {
        let all = self.list(ticket_id)?;
        let w = want.trim().trim_start_matches('#');
        if w.is_empty() {
            return Err(OrchError::Refused("name the subtask: its id, an id prefix or its number (`infantry ticket subtask list <ticket>` shows them)".into()));
        }
        if let Some(s) = all.iter().find(|s| s.id == w) {
            return Ok(s.clone());
        }
        if let Ok(n) = w.parse::<i64>() {
            if let Some(s) = all.iter().find(|s| s.position == n) {
                return Ok(s.clone());
            }
        }
        let hits: Vec<&Subtask> = all.iter().filter(|s| s.id.starts_with(w)).collect();
        match hits.len() {
            1 => Ok(hits[0].clone()),
            0 => Err(OrchError::Refused(format!("ticket {ticket_id} has no subtask '{w}' (it has {})", all.len()))),
            n => Err(OrchError::Refused(format!("'{w}' names {n} subtasks of ticket {ticket_id}: use more of the id or the number"))),
        }
    }

    /// Sets the state (and proof / reason), who and when.
    pub fn set_state(&self, id: &str, state: &str, proof: Option<&str>, reason: Option<&str>, by: &str, now: i64) -> Result<Subtask, OrchError> {
        self.db
            .write(|c| {
                c.execute(
                    "UPDATE infantry_board_subtasks SET state = ?2, proof = ?3, reason = ?4, changed_by = ?5, changed_at = ?6 WHERE id = ?1",
                    params![id, state, proof, reason, by, now],
                )?;
                c.query_row("SELECT * FROM infantry_board_subtasks WHERE id = ?1", [id], subtask_of)
            })
            .map_err(failed)
    }

    pub fn set_text(&self, id: &str, title: Option<&str>, text: Option<&str>, by: &str, now: i64) -> Result<Subtask, OrchError> {
        self.db
            .write(|c| {
                if let Some(t) = title {
                    c.execute("UPDATE infantry_board_subtasks SET title = ?2 WHERE id = ?1", params![id, t])?;
                }
                if let Some(t) = text {
                    c.execute("UPDATE infantry_board_subtasks SET text = ?2 WHERE id = ?1", params![id, t])?;
                }
                c.execute("UPDATE infantry_board_subtasks SET changed_by = ?2, changed_at = ?3 WHERE id = ?1", params![id, by, now])?;
                c.query_row("SELECT * FROM infantry_board_subtasks WHERE id = ?1", [id], subtask_of)
            })
            .map_err(failed)
    }

    /// Deletes one and renumbers the rest of its ticket.
    pub fn remove(&self, ticket_id: &str, id: &str) -> Result<(), OrchError> {
        self.db
            .write(|c| {
                let tx = c.transaction()?;
                tx.execute("DELETE FROM infantry_board_subtasks WHERE id = ?1", [id])?;
                let ids: Vec<String> = {
                    let mut st = tx.prepare("SELECT id FROM infantry_board_subtasks WHERE ticket_id = ?1 ORDER BY position")?;
                    let v = st.query_map([ticket_id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
                    v
                };
                for (i, sid) in ids.iter().enumerate() {
                    tx.execute("UPDATE infantry_board_subtasks SET position = ?2 WHERE id = ?1", params![sid, i as i64 + 1])?;
                }
                tx.commit()
            })
            .map_err(failed)
    }
}

/// The subtasks that keep a ticket from closing (open or blocked). Empty = the ticket may complete.
pub fn unfinished(all: &[Subtask]) -> Vec<Subtask> {
    all.iter().filter(|s| s.state == OPEN || s.state == BLOCKED).cloned().collect()
}

/// The titles of the numbered list (`N. text`) in a description, in order, deduplicated by number: the ONE conversion
/// source. A stored RELATED block is skipped. Empty when the description has no such line.
pub fn numbered_titles(description: &str) -> Vec<String> {
    let body = crate::brief::strip_related(description);
    let mut seen: Vec<u32> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    for line in body.lines() {
        let t = line.trim_start();
        let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() || digits.len() > 4 {
            continue;
        }
        let rest = &t[digits.len()..];
        let Some(title) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(".\t")) else { continue };
        let Ok(n) = digits.parse::<u32>() else { continue };
        let title = title.trim();
        if title.is_empty() || seen.contains(&n) {
            continue;
        }
        seen.push(n);
        out.push(title.to_string());
    }
    out
}

/// SUBTASKS-1B: one step found in a description by [`description_steps`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescStep {
    pub title: String,
    /// A `- [x] ...` line: the author ticked it in the text.
    pub ticked: bool,
}

/// SUBTASKS-1B: the ONE short-code reader. The steps a description writes, in line order, any of:
/// `N. x` (the numbered list, deduplicated by number as [`numbered_titles`] does), `- [ ] x` / `* [ ] x`, `- [x] x`
/// (ticked) and a `/sub a; b; c` line (a semicolon list). A stored RELATED block is skipped. A title that repeats an
/// earlier one (any case) is dropped. The text is never changed.
pub fn description_steps(description: &str) -> Vec<DescStep> {
    let body = crate::brief::strip_related(description);
    let mut seen_numbers: Vec<u32> = Vec::new();
    let mut out: Vec<DescStep> = Vec::new();
    let push = |out: &mut Vec<DescStep>, title: &str, ticked: bool| {
        let title = title.trim();
        if title.is_empty() || out.iter().any(|s| s.title.eq_ignore_ascii_case(title)) {
            return;
        }
        out.push(DescStep { title: title.to_string(), ticked });
    };
    for line in body.lines() {
        let t = line.trim_start();
        if let Some(list) = t.strip_prefix("/sub ").or_else(|| t.strip_prefix("/sub\t")) {
            for part in list.split(';') {
                push(&mut out, part, false);
            }
            continue;
        }
        let mut boxed = None;
        for bullet in ["- ", "* "] {
            if let Some(rest) = t.strip_prefix(bullet) {
                for (mark, ticked) in [("[ ] ", false), ("[x] ", true), ("[X] ", true)] {
                    if let Some(title) = rest.strip_prefix(mark) {
                        boxed = Some((title, ticked));
                    }
                }
            }
        }
        if let Some((title, ticked)) = boxed {
            push(&mut out, title, ticked);
            continue;
        }
        let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() || digits.len() > 4 {
            continue;
        }
        let rest = &t[digits.len()..];
        let Some(title) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(".\t")) else { continue };
        let Ok(n) = digits.parse::<u32>() else { continue };
        if seen_numbers.contains(&n) {
            continue;
        }
        seen_numbers.push(n);
        push(&mut out, title, false);
    }
    out
}

/// SUBTASKS-1B: the `titles` argument of `add_many` (a tool or CLI list): each entry is a string (`title` or
/// `title :: text`) or an object `{title, text?}`.
pub fn items_from_json(v: &serde_json::Value) -> Result<Vec<SubtaskInput>, String> {
    let arr = v.as_array().ok_or("titles must be a list of subtask titles (\"title\" or \"title :: text\") or {\"title\": ..., \"text\": ...} objects")?;
    arr.iter()
        .map(|e| match e {
            serde_json::Value::String(raw) => Ok(match raw.split_once(" :: ") {
                Some((t, x)) => SubtaskInput { title: t.trim().to_string(), text: Some(x.trim().to_string()) },
                None => SubtaskInput { title: raw.trim().to_string(), text: None },
            }),
            o @ serde_json::Value::Object(_) => serde_json::from_value::<SubtaskInput>(o.clone()).map_err(|e| format!("a titles entry must be {{\"title\": ..., \"text\": ...}}: {e}")),
            _ => Err("a titles entry must be a string or a {\"title\", \"text\"} object".to_string()),
        })
        .collect()
}

/// The brief's subtask section: a numbered list with the ids and the exact command / tool that marks each done.
pub fn brief_section(ticket_id: &str, all: &[Subtask]) -> String {
    let mut s = "SUBTASKS of this ticket (the ticket closes ONLY when every subtask is done with its proof):\n".to_string();
    for t in all {
        let extra = match (t.state.as_str(), t.reason.as_deref()) {
            (BLOCKED, Some(r)) | (WAIVED, Some(r)) => format!(" - {r}"),
            _ => String::new(),
        };
        s.push_str(&format!("{}. [{}] {} (id {}){extra}\n", t.position, t.state, t.title, t.id));
        if !t.text.trim().is_empty() {
            for l in t.text.lines() {
                s.push_str(&format!("   {l}\n"));
            }
        }
    }
    s.push_str(&format!(
        "Mark each one done with its proof: `infantry ticket subtask done {ticket_id} <n|id> --proof \"<what you ran or changed and what you saw>\"` \
         (MCP: infantry_subtask_done ticketId={ticket_id} subtaskId=<n|id> proof=\"...\"). A subtask without a proof is refused. \
         Cannot finish one? Block it: `infantry ticket subtask block {ticket_id} <n|id> --reason \"<what blocks it>\"` (MCP: infantry_subtask_block), then stop."
    ));
    s
}

/// The finish line for a ticket that has subtasks.
pub const FINISH_LINE_SUBTASKS: &str = "WHEN YOU ARE FINISHED: mark every subtask done with its proof (see SUBTASKS below). \
The ticket closes itself when the last subtask is done: do not post a completing done comment before that, it is refused while a subtask is open or blocked. \
If you cannot finish a subtask, block it with the reason (it posts a kind issue comment) and stop. A ticket is done only when every subtask is proven.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_titles_in_order() {
        assert_eq!(numbered_titles("intro\n1. BASE: a\n  2. READ: b\n2. dup\n3.nospace\n10. last"), vec!["BASE: a", "READ: b", "last"]);
        assert!(numbered_titles("no list here").is_empty());
    }
}

/// SUBTASKS-4: the `subtasks` frame `{ticketId, subtasks, completed}`: the answer to a `subtask_list`/`subtask_act` and
/// the push every client gets when a subtask changes, whoever changed it (a tool, the CLI, a frame).
pub fn frame(ticket_id: &str, all: &[Subtask], completed: bool) -> infantry_protocol::Envelope {
    let body = serde_json::json!({ "ticketId": ticket_id, "subtasks": all, "completed": completed });
    infantry_protocol::Envelope::new("subtasks", body.to_string())
}
