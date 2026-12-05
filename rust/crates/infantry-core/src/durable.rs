// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! RESUME-FALLBACK-1: state files that survive a power loss.
//!
//! A plain `write` + `rename` leaves the new bytes in the OS cache only; the rename's metadata can reach the disk first,
//! so a power cut right after leaves the file at its full length but all NUL bytes (seen on a worker's transcript and on
//! git refs). Flushing the temp file's data before the rename means the target is either the old file or the new one.
use std::io::{self, Write};
use std::path::Path;

/// Writes `bytes` to `path` (created or truncated) and flushes them to the disk before returning.
pub fn write_synced(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    let mut f = std::fs::File::create(path)?;
    f.write_all(bytes.as_ref())?;
    f.sync_all()
}

/// Replaces `target` with `bytes`: a temp file beside it, flushed to the disk, then renamed over (one atomic replace;
/// on Windows std's rename is `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`). The folder is created when missing.
pub fn write_atomic(target: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    if let Some(d) = target.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d)?;
    }
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let tmp = target.with_file_name(format!("{name}.{}.tmp", std::process::id()));
    let done = write_synced(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, target));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_the_file_and_leaves_no_temp_behind() {
        let dir = std::env::temp_dir().join(format!("infantry-durable-{}-{}", std::process::id(), line!()));
        let f = dir.join("sub").join("state.json");
        write_atomic(&f, "one").unwrap();
        write_atomic(&f, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "two");
        let left: Vec<_> = std::fs::read_dir(f.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 1, "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
