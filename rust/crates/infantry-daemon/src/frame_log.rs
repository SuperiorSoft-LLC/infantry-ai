// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! The on-disk copy of a session's frame history (CHANGES-PERSIST-1): one JSON line per frame, `{"s":<sequence>,"f":<encoded
//! frame>}`, in `<state dir>/session-frames/<session id>.jsonl`. The daemon appends each frame it emits and reads the tail
//! back at startup, so a restart still replays the chat feed (file-change boxes included). Bounded by the named setting
//! `Config::replay_kept`: the file is rewritten from the kept frames once it holds twice that many.
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

fn dir(state_dir: &Path) -> PathBuf {
    state_dir.join("session-frames")
}

fn file(state_dir: &Path, sid: &str) -> PathBuf {
    // A session id is a uuid or a short word; never let one name a path outside the folder.
    let safe: String = sid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    dir(state_dir).join(format!("{safe}.jsonl"))
}

fn line(seq: i64, frame: &str) -> String {
    let mut s = serde_json::json!({"s": seq, "f": frame}).to_string();
    s.push('\n');
    s
}

/// Frames in file order -> strictly increasing numbers (CHAT-SEQ-1). Two daemons that wrote one chat leave numbers that
/// go back or repeat: a line identical to one already read is dropped (the same message twice); a line whose number is
/// not above the highest so far is a different message, kept in writing order under highest+1 (its `sequence` field is
/// rewritten to match). So a start continues above the HIGHEST number in the file, and a client never sees a step back.
fn normalize(lines: impl Iterator<Item = (i64, String)>) -> VecDeque<(i64, String)> {
    let mut out = VecDeque::new();
    let mut seen = std::collections::HashSet::new();
    let mut high = 0i64;
    for (s, f) in lines {
        if !seen.insert(f.clone()) {
            continue;
        }
        if s > high {
            high = s;
            out.push_back((s, f));
            continue;
        }
        high += 1;
        let f = match serde_json::from_str::<serde_json::Value>(&f) {
            Ok(mut v) if v.get("sequence").is_some() => {
                v["sequence"] = serde_json::json!(high);
                v.to_string()
            }
            _ => f,
        };
        out.push_back((high, f));
    }
    out
}

/// The last `keep` frames of a session, oldest first. A missing or damaged file gives what could be read.
pub fn load(state_dir: &Path, sid: &str, keep: usize) -> VecDeque<(i64, String)> {
    let Ok(text) = fs::read_to_string(file(state_dir, sid)) else { return VecDeque::new() };
    let mut out: VecDeque<(i64, String)> = normalize(
        text.lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| Some((v.get("s")?.as_i64()?, v.get("f")?.as_str()?.to_string()))),
    );
    while out.len() > keep.max(1) {
        out.pop_front();
    }
    out
}

/// Appends one frame. `lines` is how many lines the file holds (the caller tracks it); past twice `keep` the file is
/// rewritten from `history` (which already holds this frame). Returns the new line count. A failure (disk full) is
/// logged loudly and leaves the count alone: a log that cannot be written must never stop a session, and the hole it
/// leaves is marked to the client by `replay`.
pub fn append(state_dir: &Path, sid: &str, seq: i64, frame: &str, history: &VecDeque<(i64, String)>, lines: usize, keep: usize) -> usize {
    match try_append(state_dir, sid, seq, frame, history, lines, keep) {
        Ok(n) => n,
        Err(e) => {
            infantry_core::ilog!(warn, "[infantry] could not save frame {seq} of session {sid} (history on disk now has a hole): {e}");
            lines
        }
    }
}

fn try_append(state_dir: &Path, sid: &str, seq: i64, frame: &str, history: &VecDeque<(i64, String)>, lines: usize, keep: usize) -> std::io::Result<usize> {
    let path = file(state_dir, sid);
    fs::create_dir_all(dir(state_dir))?;
    if lines + 1 > keep.max(1) * 2 {
        let body: String = history.iter().map(|(s, f)| line(*s, f)).collect();
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, body)?;
        fs::rename(&tmp, &path)?;
        return Ok(history.len());
    }
    let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
    // A failed earlier write can leave a half line: start on a fresh line so it cannot swallow this frame.
    let mut text = line(seq, frame);
    if f.metadata().map(|m| m.len() > 0).unwrap_or(false) && !ends_with_newline(&path) {
        text.insert(0, '\n');
    }
    f.write_all(text.as_bytes())?;
    Ok(lines + 1)
}

fn ends_with_newline(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(path) else { return true };
    let mut b = [0u8; 1];
    f.seek(SeekFrom::End(-1)).is_ok() && f.read_exact(&mut b).is_ok() && b[0] == b'\n'
}

/// Drops a session's log (the session was deleted).
pub fn remove(state_dir: &Path, sid: &str) {
    let _ = fs::remove_file(file(state_dir, sid));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("frame-log-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn frames_survive_a_reload_in_order() {
        let d = tmp("reload");
        let mut h = VecDeque::new();
        let mut n = 0;
        for i in 1..=4 {
            let f = format!(r#"{{"type":"status","sequence":{i}}}"#);
            h.push_back((i, f.clone()));
            n = append(&d, "s1", i, &f, &h, n, 100);
        }
        let back = load(&d, "s1", 100);
        assert_eq!(back.iter().map(|x| x.0).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
        assert_eq!(back[2].1, r#"{"type":"status","sequence":3}"#);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_half_written_line_does_not_swallow_the_next_frame() {
        let d = tmp("half");
        fs::create_dir_all(dir(&d)).unwrap();
        fs::write(file(&d, "s1"), "{\"s\":1,\"f\":\"a\"}
{\"s\":2,\"f\":\"b").unwrap();
        let h = VecDeque::new();
        append(&d, "s1", 3, "c", &h, 2, 100);
        assert_eq!(load(&d, "s1", 10).iter().map(|x| x.0).collect::<Vec<_>>(), vec![1, 3]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn the_file_is_bounded_by_the_kept_count() {
        let d = tmp("bound");
        let keep = 3;
        let mut h = VecDeque::new();
        let mut n = 0;
        for i in 1..=20 {
            h.push_back((i, format!("f{i}")));
            while h.len() > keep {
                h.pop_front();
            }
            n = append(&d, "s1", i, &format!("f{i}"), &h, n, keep);
        }
        assert!(n <= keep * 2, "{n}");
        let back = load(&d, "s1", keep);
        assert_eq!(back.iter().map(|x| x.0).collect::<Vec<_>>(), vec![18, 19, 20]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn repeated_and_backward_numbers_load_once_in_order_above_the_highest() {
        let d = tmp("seq1");
        let mut hist = VecDeque::new();
        let fr = |n: i64, t: &str| format!(r#"{{"type":"status","sequence":{n},"data":"{t}"}}"#);
        let mut lines = 0;
        // 1..3, then a second writer restarts at 2 with different messages, one exact repeat of 3, then 4.
        for (n, t) in [(1, "a"), (2, "b"), (3, "c"), (2, "x"), (3, "c"), (3, "y"), (4, "d")] {
            let f = fr(n, t);
            hist.push_back((n, f.clone()));
            lines = append(&d, "s", n, &f, &hist, lines, 100);
        }
        let back = load(&d, "s", 100);
        let seqs: Vec<i64> = back.iter().map(|h| h.0).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6]);
        let texts: Vec<String> = back.iter().map(|h| serde_json::from_str::<serde_json::Value>(&h.1).unwrap()["data"].as_str().unwrap().to_string()).collect();
        assert_eq!(texts, vec!["a", "b", "c", "x", "y", "d"]);
        for (s, f) in &back {
            assert_eq!(serde_json::from_str::<serde_json::Value>(f).unwrap()["sequence"], *s);
        }
    }

    #[test]
    fn a_damaged_line_is_skipped_and_remove_deletes() {
        let d = tmp("bad");
        fs::create_dir_all(dir(&d)).unwrap();
        fs::write(file(&d, "s1"), "not json\n{\"s\":1,\"f\":\"a\"}\n{\"s\":\n").unwrap();
        assert_eq!(load(&d, "s1", 10).len(), 1);
        remove(&d, "s1");
        assert!(load(&d, "s1", 10).is_empty());
        assert!(load(&d, "../x", 10).is_empty());
        let _ = fs::remove_dir_all(&d);
    }
}
