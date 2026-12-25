// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! The start brief: the worker's first prompt, composed from the ticket, its links, the live RELATED
//! DONE-RULE-1: when a completing done comment is refused. A ticket whose description is a numbered list closes only
//! when the comment answers every number; a comment that says it is not done never completes. Both rules live here.

/// Phrases that mean "this is not done" (matched case-insensitively). The ONE list.
pub const NOT_DONE_WORDS: &[&str] = &["not done", "not complete", "skipped", "unfinished"];

/// The numbers of the numbered list in a ticket description: lines that start `1.`, `2.` ... (after spaces). The ONE
/// definition. Sorted, no duplicates; empty when the description has no such line.
pub fn numbered_items(description: &str) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for line in description.lines() {
        let t = line.trim_start();
        let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() || digits.len() > 4 {
            continue;
        }
        let rest = &t[digits.len()..];
        if rest.starts_with(". ") || rest == "." || rest.starts_with(".\t") {
            if let Ok(n) = digits.parse::<u32>() {
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
    }
    out.sort_unstable();
    out
}

/// Whether the comment names item `n`: `n:`, `n)`, `#n` or `item n` / `items n` (a whole number, never part of a longer one).
fn names_item(body: &str, n: u32) -> bool {
    let lower = body.to_lowercase();
    let b = lower.as_bytes();
    let want = n.to_string();
    let mut from = 0;
    while let Some(p) = lower[from..].find(&want) {
        let s = from + p;
        let e = s + want.len();
        from = s + 1;
        let before_digit = s > 0 && b[s - 1].is_ascii_digit();
        let after_digit = e < b.len() && b[e].is_ascii_digit();
        if before_digit || after_digit {
            continue;
        }
        let head = lower[..s].trim_end_matches(' ');
        let hash = s > 0 && b[s - 1] == b'#';
        let item_word = head.ends_with("item") || head.ends_with("items");
        let tail = lower[e..].chars().next();
        if hash || item_word || matches!(tail, Some(':') | Some(')')) {
            return true;
        }
    }
    false
}

/// The numbers of the description's list that the comment does not name.
pub fn missing_items(description: &str, body: &str) -> Vec<u32> {
    numbered_items(description).into_iter().filter(|n| !names_item(body, *n)).collect()
}

/// The first not-done phrase the comment contains.
pub fn not_done_word(body: &str) -> Option<&'static str> {
    let lower = body.to_lowercase();
    NOT_DONE_WORDS.iter().copied().find(|w| lower.contains(w))
}

/// The refusal for a done comment that says it is not done (also the first rule for a ticket WITH subtasks), or None.
pub fn not_done_refusal(body: &str) -> Option<String> {
    not_done_word(body).map(|w| {
        format!(
            "this done comment says it is not done (\"{w}\"), so the ticket was NOT completed: post kind issue instead (the finished and unfinished items and what blocks each), or finish the work first. Your text was kept as an issue comment."
        )
    })
}

/// The refusal for a completing done comment, or None when it may complete. The numbered-list check is the FALLBACK
/// for a ticket without subtasks (SUBTASKS-1): a ticket with subtasks uses the subtask gate instead.
pub fn refusal(description: &str, body: &str) -> Option<String> {
    if let Some(why) = not_done_refusal(body) {
        return Some(why);
    }
    let missing = missing_items(description, body);
    if missing.is_empty() {
        return None;
    }
    let list = missing.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
    Some(format!(
        "this ticket has a numbered list and your done comment does not answer item(s) {list}, so the ticket was NOT completed: answer every number (\"1:\", \"item 3\" or \"#3\"), or post kind issue instead naming the missing items. Your text was kept as an issue comment."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_names() {
        assert_eq!(numbered_items("x\n1. a\n  2. b\n10. c\n2. dup\n3.nospace"), vec![1, 2, 10]);
        assert!(names_item("1: a", 1) && names_item("item 3", 3) && names_item("items 4", 4) && names_item("see #5", 5) && names_item("6) x", 6));
        assert!(!names_item("11: a", 1) && !names_item("version 3 here", 3) && !names_item("21:", 1));
        assert!(refusal("1. a\n2. b", "1: ok 2: ok").is_none());
        assert!(refusal("no list", "all good").is_none());
        assert!(refusal("no list", "Skipped two").is_some());
    }
}
