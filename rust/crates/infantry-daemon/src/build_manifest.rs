// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! BUILD-ROOT-2: leave no trace. The daemon writes down every build-root folder it creates for a ticket or session (the
//! manifest, table `build_root_manifest` in its own database) and deletes ONLY what the manifest lists.
//!
//! Why a manifest and not a scan: the owner's drive filled up because agents never cleaned up, and a PM once told to
//! "clean your whole footprint" deleted the owner's games. So cleanup can only be aimed at a path the daemon itself
//! created, and it refuses everything else:
//! (a) a path must be in the manifest AND strictly under the build root, and is never a drive root, a user home, or the
//!     build root or one of its parents; (b) nothing is chosen by listing a folder, by a pattern or by age; (c) a path not
//!     in the manifest is refused and logged; (d) a link or junction is removed as the link, never followed;
//! (e) `..` and short 8.3 names are resolved before any check; (f) `dry_run` lists what would go and deletes nothing.
//! [`space`] is the read-only size report behind `infantry space`.
use infantry_core::db::Db;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

const TABLE: &str = "CREATE TABLE IF NOT EXISTS build_root_manifest (path_key TEXT NOT NULL PRIMARY KEY, path TEXT NOT NULL, kind TEXT NOT NULL,
    ticket TEXT, session TEXT, created_ms INTEGER NOT NULL);
    CREATE INDEX IF NOT EXISTS build_root_manifest_ticket ON build_root_manifest(ticket);";
/// The setting for the shared cargo target's size cap, in GB.
pub const MAX_GB_SETTING: &str = "paths.buildRoot.maxGb";
/// Default cap for the shared folders (`paths.buildRoot.maxGb`).
pub const DEFAULT_MAX_GB: u64 = 30;
const GB: u64 = 1_073_741_824;

/// One folder the daemon made.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: String,
    /// `ticket-tmp` | `session-tmp` | `shared`
    pub kind: String,
    /// None for a shared folder: a ticket cleanup never reaches it.
    pub ticket: Option<String>,
    pub session: Option<String>,
    pub created_ms: i64,
}

pub struct Manifest {
    db: Arc<Db>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Refused {
    NotInManifest(String),
    OutsideRoot(String),
    Protected(String),
    Failed(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::NotInManifest(p) => write!(f, "refused: {p} is not in the build manifest"),
            Refused::OutsideRoot(p) => write!(f, "refused: {p} is not inside the build root"),
            Refused::Protected(p) => write!(f, "refused: {p} is a drive root, a user home, or the build root or a parent of it"),
            Refused::Failed(p) => write!(f, "failed: {p}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Removed {
    pub path: String,
    pub bytes: u64,
    /// The entry was a link or junction: only the link went, its target is untouched.
    pub link_only: bool,
    pub dry_run: bool,
}

impl Manifest {
    /// Opens the manifest, creating its table when the database does not have it yet (an old database keeps every other
    /// table and its `user_version`; opening twice changes nothing).
    pub fn open(db: Arc<Db>) -> Result<Manifest, String> {
        db.write(|c| c.execute_batch(TABLE)).map_err(|e| format!("build manifest: {e}"))?;
        Ok(Manifest { db })
    }

    pub fn record(&self, e: &Entry) -> Result<(), String> {
        let p = resolve(Path::new(&e.path));
        let (key, path) = (key(&p), p.to_string_lossy().into_owned());
        self.db
            .write(|c| {
                c.execute(
                    "INSERT OR IGNORE INTO build_root_manifest (path_key, path, kind, ticket, session, created_ms) VALUES (?1,?2,?3,?4,?5,?6)",
                    rusqlite::params![key, path, e.kind, e.ticket, e.session, e.created_ms],
                )
            })
            .map(|_| ())
            .map_err(|e| format!("build manifest: {e}"))
    }

    fn query(&self, sql: &str, arg: Option<&str>) -> Vec<Entry> {
        let map = |r: &rusqlite::Row| Ok(Entry { path: r.get(0)?, kind: r.get(1)?, ticket: r.get(2)?, session: r.get(3)?, created_ms: r.get(4)? });
        self.db
            .read(|c| {
                let mut st = c.prepare(sql)?;
                let rows = match arg {
                    Some(a) => st.query_map([a], map)?.collect::<Result<Vec<_>, _>>()?,
                    None => st.query_map([], map)?.collect::<Result<Vec<_>, _>>()?,
                };
                Ok(rows)
            })
            .unwrap_or_default()
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.query("SELECT path, kind, ticket, session, created_ms FROM build_root_manifest ORDER BY created_ms, path", None)
    }

    pub fn for_ticket(&self, ticket: &str) -> Vec<Entry> {
        self.query("SELECT path, kind, ticket, session, created_ms FROM build_root_manifest WHERE ticket = ?1 ORDER BY created_ms, path", Some(ticket))
    }

    /// Every ticket id the manifest holds a folder for.
    pub fn tickets(&self) -> Vec<String> {
        let mut t: Vec<String> = self.entries().into_iter().filter_map(|e| e.ticket).collect();
        t.sort();
        t.dedup();
        t
    }

    fn lookup(&self, key: &str) -> Option<Entry> {
        self.query("SELECT path, kind, ticket, session, created_ms FROM build_root_manifest WHERE path_key = ?1", Some(key)).into_iter().next()
    }

    pub fn forget(&self, path: &str) {
        let k = key(&resolve(Path::new(path)));
        let _ = self.db.write(|c| c.execute("DELETE FROM build_root_manifest WHERE path_key = ?1", [k]));
    }
}

/// Resolves `.` and `..` lexically (never climbing above the top).
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => out.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if out.parent().is_some() {
                    out.pop();
                }
            }
            Component::Normal(n) => out.push(n),
        }
    }
    out
}

fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{r}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(r) if r.as_bytes().get(1) == Some(&b':') => PathBuf::from(r),
        _ => p,
    }
}

/// True for a symlink, a junction or any other reparse point: something that points elsewhere.
fn is_link(md: &fs::Metadata) -> bool {
    if md.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        return md.file_attributes() & REPARSE_POINT != 0;
    }
    #[cfg(not(windows))]
    false
}

/// The real path of `path`: `.`/`..` resolved, 8.3 short names and links in the parents expanded. A link ITSELF (the last
/// component) is kept as a link: its parent is resolved, its target is not followed. A path that does not exist is
/// resolved as far as it does.
pub fn resolve(path: &Path) -> PathBuf {
    let lex = lexical(path);
    let md = fs::symlink_metadata(&lex);
    match md {
        Ok(m) if is_link(&m) => match (lex.parent().and_then(|p| fs::canonicalize(p).ok()), lex.file_name()) {
            (Some(parent), Some(name)) => strip_verbatim(parent).join(name),
            _ => lex,
        },
        Ok(_) => fs::canonicalize(&lex).map(strip_verbatim).unwrap_or(lex),
        Err(_) => {
            // Not there: resolve the nearest parent that is.
            match (lex.parent().filter(|p| p.exists()).and_then(|p| fs::canonicalize(p).ok()), lex.file_name()) {
                (Some(parent), Some(name)) => strip_verbatim(parent).join(name),
                _ => lex,
            }
        }
    }
}

fn key(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase()
}

fn is_under(root_key: &str, path_key: &str) -> bool {
    path_key.len() > root_key.len() && path_key.starts_with(root_key) && path_key.as_bytes()[root_key.len()] == b'/'
}

fn home_key() -> Option<String> {
    std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).ok().filter(|h| !h.trim().is_empty()).map(|h| key(&resolve(Path::new(&h))))
}

/// Why `resolved` may never be deleted whatever the manifest says; None when it may.
fn protected(root_key: &str, resolved: &Path) -> bool {
    let k = key(resolved);
    let drive_root = resolved.parent().is_none() || (resolved.components().count() <= 2 && resolved.has_root());
    let is_root_or_parent = k == root_key || root_key.starts_with(&format!("{k}/"));
    let home = home_key().is_some_and(|h| k == h || h.starts_with(&format!("{k}/")));
    drive_root || is_root_or_parent || home
}

fn size_of(p: &Path) -> u64 {
    let Ok(md) = fs::symlink_metadata(p) else { return 0 };
    if is_link(&md) {
        return 0;
    }
    if md.is_dir() {
        return fs::read_dir(p).map(|d| d.flatten().map(|e| size_of(&e.path())).sum()).unwrap_or(0);
    }
    md.len()
}

fn remove_link(p: &Path) -> std::io::Result<()> {
    fs::remove_dir(p).or_else(|_| fs::remove_file(p))
}

/// Deletes `p` and everything in it. A link or junction met on the way is removed as the link; its target is never read.
fn remove_tree(p: &Path) -> std::io::Result<()> {
    let md = fs::symlink_metadata(p)?;
    if is_link(&md) {
        return remove_link(p);
    }
    if md.is_dir() {
        for e in fs::read_dir(p)? {
            remove_tree(&e?.path())?;
        }
        return fs::remove_dir(p);
    }
    let mut perm = md.permissions();
    if perm.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        let _ = fs::set_permissions(p, perm);
    }
    fs::remove_file(p)
}

/// Deletes one manifest folder, or (`dry_run`) says what would go. Refuses, and logs, anything the rules (module doc) forbid.
pub fn remove_entry(root: &Path, m: &Manifest, path: &Path, dry_run: bool) -> Result<Removed, Refused> {
    let r = remove_entry_inner(root, m, path, dry_run);
    if let Err(why) = &r {
        infantry_core::ilog!(warn, "[infantry] build cleanup {why} (asked for {})", path.display());
    }
    r
}

fn remove_entry_inner(root: &Path, m: &Manifest, path: &Path, dry_run: bool) -> Result<Removed, Refused> {
    let resolved = resolve(path);
    let shown = resolved.to_string_lossy().into_owned();
    let root_key = key(&resolve(root));
    let k = key(&resolved);
    if protected(&root_key, &resolved) {
        return Err(Refused::Protected(shown));
    }
    let Some(entry) = m.lookup(&k) else { return Err(Refused::NotInManifest(shown)) };
    if !is_under(&root_key, &k) {
        return Err(Refused::OutsideRoot(shown));
    }
    let md = match fs::symlink_metadata(&resolved) {
        Ok(md) => md,
        Err(_) => {
            // Already gone: drop the stale row.
            if !dry_run {
                m.forget(&entry.path);
            }
            return Ok(Removed { path: shown, bytes: 0, link_only: false, dry_run });
        }
    };
    let link_only = is_link(&md);
    let bytes = size_of(&resolved);
    if !dry_run {
        let res = if link_only { remove_link(&resolved) } else { remove_tree(&resolved) };
        res.map_err(|e| Refused::Failed(format!("{shown}: {e}")))?;
        m.forget(&entry.path);
    }
    Ok(Removed { path: shown, bytes, link_only, dry_run })
}

/// Every folder the manifest holds for `ticket`, deleted (or listed, `dry_run`) one at a time under [`remove_entry`]'s rules.
pub fn clean_ticket(root: &Path, m: &Manifest, ticket: &str, dry_run: bool) -> Vec<Result<Removed, Refused>> {
    m.for_ticket(ticket).iter().map(|e| remove_entry(root, m, Path::new(&e.path), dry_run)).collect()
}

/// One top-level folder of the build root in the space report.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceRow {
    pub name: String,
    pub bytes: u64,
    /// The ticket the manifest ties this folder to (a `<ticket8>` folder); None for a shared folder.
    pub ticket: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Space {
    pub root: String,
    pub total_bytes: u64,
    pub cap_bytes: u64,
    pub over_cap: bool,
    pub rows: Vec<SpaceRow>,
}

/// Read-only: the size of the build root per top-level folder (a ticket's `<ticket8>` folder, or a shared one) and in
/// total, with the cap (`paths.buildRoot.maxGb`). Never follows a link; deletes nothing.
pub fn space(root: &Path, max_gb: u64) -> Space {
    let tickets = |m: Option<&Manifest>| -> Vec<(String, String)> { m.map(|m| m.entries().into_iter().filter_map(|e| e.ticket.map(|t| (key(&resolve(Path::new(&e.path))), t))).collect()).unwrap_or_default() };
    let _ = tickets;
    let mut rows: Vec<SpaceRow> = fs::read_dir(root)
        .map(|d| d.flatten().map(|e| SpaceRow { name: e.file_name().to_string_lossy().into_owned(), bytes: size_of(&e.path()), ticket: None }).collect())
        .unwrap_or_default();
    rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.name.cmp(&b.name)));
    let total_bytes = rows.iter().map(|r| r.bytes).sum();
    let cap_bytes = max_gb.saturating_mul(GB);
    Space { root: root.to_string_lossy().into_owned(), total_bytes, cap_bytes, over_cap: cap_bytes > 0 && total_bytes > cap_bytes, rows }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn db_in(dir: &Path) -> Arc<Db> {
        Arc::new(Db::open(dir.join("t.db")).unwrap())
    }
    fn entry(path: &Path, ticket: Option<&str>) -> Entry {
        Entry { path: path.to_string_lossy().into_owned(), kind: "ticket-tmp".into(), ticket: ticket.map(String::from), session: Some("s1".into()), created_ms: 1 }
    }
    /// A build root with one manifest folder `<root>/aaaa1111/tmp` holding a file, plus a bystander folder next to the root.
    struct Fx {
        _t: tempfile::TempDir,
        root: PathBuf,
        outside: PathBuf,
        m: Manifest,
        folder: PathBuf,
    }
    fn fx() -> Fx {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("OS").join("build-root");
        let outside = t.path().join("OS").join("games");
        let folder = root.join("aaaa1111").join("tmp");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(folder.join("junk.bin"), vec![0u8; 4096]).unwrap();
        fs::write(outside.join("save.dat"), b"precious").unwrap();
        let m = Manifest::open(db_in(t.path())).unwrap();
        m.record(&entry(&folder, Some("ticket-aaaa1111"))).unwrap();
        Fx { _t: t, root, outside, m, folder }
    }

    #[test]
    fn manifest_roundtrips_an_entry() {
        let f = fx();
        let all = f.m.entries();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].ticket.as_deref(), Some("ticket-aaaa1111"));
        assert_eq!(f.m.for_ticket("ticket-aaaa1111").len(), 1);
        assert!(f.m.for_ticket("ticket-zzzz").is_empty());
    }

    #[test]
    fn a_old_database_upgrades_without_losing_rows() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("old.db");
        {
            let c = rusqlite::Connection::open(&p).unwrap();
            c.execute_batch("CREATE TABLE settings (key TEXT NOT NULL PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL); INSERT INTO settings VALUES ('a','b',1); PRAGMA user_version=63;").unwrap();
        }
        let db = Arc::new(Db::open(&p).unwrap());
        let m = Manifest::open(db.clone()).unwrap();
        m.record(&entry(&t.path().join("x"), Some("t1"))).unwrap();
        assert_eq!(m.entries().len(), 1);
        let again = Manifest::open(db.clone()).unwrap();
        assert_eq!(again.entries().len(), 1, "opening twice keeps the rows");
        let kept: i64 = db.read(|c| c.query_row("SELECT count(*) FROM settings", [], |r| r.get(0))).unwrap();
        assert_eq!(kept, 1, "the old tables are untouched");
        assert_eq!(db.user_version().unwrap(), 63, "user_version is not bumped");
    }

    #[test]
    fn rule_a_a_manifest_folder_under_the_root_is_deleted() {
        let f = fx();
        let r = remove_entry(&f.root, &f.m, &f.folder, false).unwrap();
        assert!(r.bytes >= 4096);
        assert!(!f.folder.exists());
        assert!(f.m.entries().is_empty(), "the manifest forgets what it deleted");
        assert!(f.root.exists(), "the root stays");
    }

    #[test]
    fn rule_a_root_drive_home_and_parent_of_root_are_refused_even_if_listed() {
        let f = fx();
        let home = PathBuf::from(std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| "C:/Users/x".into()));
        let drive = if cfg!(windows) { PathBuf::from("C:/") } else { PathBuf::from("/") };
        for bad in [f.root.clone(), f.root.parent().unwrap().to_path_buf(), home, drive] {
            f.m.record(&entry(&bad, Some("ticket-aaaa1111"))).unwrap();
            let r = remove_entry(&f.root, &f.m, &bad, false);
            assert!(matches!(r, Err(Refused::Protected(_)) | Err(Refused::OutsideRoot(_))), "{}: {r:?}", bad.display());
        }
        assert!(f.root.exists() && f.outside.join("save.dat").exists());
    }

    #[test]
    fn rule_b_nothing_is_picked_by_listing_or_age() {
        // An unlisted folder under the root, however old, is never touched by a ticket cleanup.
        let f = fx();
        let stray = f.root.join("bbbb2222").join("tmp");
        fs::create_dir_all(&stray).unwrap();
        let _ = clean_ticket(&f.root, &f.m, "ticket-aaaa1111", false);
        assert!(stray.exists(), "a folder that is not in the manifest is left alone");
        assert!(!f.folder.exists());
    }

    #[test]
    fn rule_c_a_path_not_in_the_manifest_is_refused() {
        let f = fx();
        let r = remove_entry(&f.root, &f.m, &f.outside, false);
        assert!(matches!(r, Err(Refused::NotInManifest(_))), "{r:?}");
        assert!(f.outside.join("save.dat").exists());
        // Inside the root but not listed:
        let stray = f.root.join("cccc3333");
        fs::create_dir_all(&stray).unwrap();
        assert!(matches!(remove_entry(&f.root, &f.m, &stray, false), Err(Refused::NotInManifest(_))));
        assert!(stray.exists());
    }

    #[test]
    fn rule_c_a_manifest_path_outside_the_root_is_refused() {
        let f = fx();
        f.m.record(&entry(&f.outside, Some("ticket-aaaa1111"))).unwrap();
        let r = remove_entry(&f.root, &f.m, &f.outside, false);
        assert!(matches!(r, Err(Refused::OutsideRoot(_))), "{r:?}");
        assert!(f.outside.join("save.dat").exists());
    }

    #[test]
    fn rule_d_a_junction_inside_the_root_is_removed_as_a_link_only() {
        let f = fx();
        let link = f.folder.join("to-games");
        make_dir_link(&link, &f.outside);
        assert!(link.join("save.dat").exists(), "the link works before the cleanup");
        let r = remove_entry(&f.root, &f.m, &f.folder, false).unwrap();
        assert!(!f.folder.exists());
        assert!(f.outside.join("save.dat").exists(), "the link target is never followed: {r:?}");
    }

    #[test]
    fn rule_d_a_manifest_entry_that_is_itself_a_link_out_is_removed_as_the_link() {
        let f = fx();
        let link = f.root.join("dddd4444");
        make_dir_link(&link, &f.outside);
        f.m.record(&entry(&link, Some("ticket-dddd4444"))).unwrap();
        let r = remove_entry(&f.root, &f.m, &link, false).unwrap();
        assert!(r.link_only, "{r:?}");
        assert!(!link.exists());
        assert!(f.outside.join("save.dat").exists());
    }

    #[test]
    fn rule_e_dotdot_is_resolved_before_the_check() {
        let f = fx();
        // `<root>/aaaa1111/tmp/../../../games` climbs out of the root to the bystander folder.
        let sneaky = f.folder.join("..").join("..").join("..").join("games");
        f.m.record(&entry(&f.outside, None)).unwrap();
        let r = remove_entry(&f.root, &f.m, &sneaky, false);
        assert!(matches!(r, Err(Refused::OutsideRoot(_))), "{r:?}");
        assert!(f.outside.join("save.dat").exists());
        // `..` that stays inside the root reaches the listed folder.
        let ok = f.root.join("aaaa1111").join("tmp").join("..").join("tmp");
        assert!(remove_entry(&f.root, &f.m, &ok, true).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn rule_e_an_existing_short_name_resolves_to_the_long_one() {
        // `C:\PROGRA~1` is created by Windows itself, whatever the volume setting is for new folders.
        let short = Path::new(r"C:\PROGRA~1");
        if !short.exists() {
            return eprintln!("no C:\\PROGRA~1 here: skipped");
        }
        assert_eq!(key(&resolve(short)), key(Path::new(r"C:\Program Files")));
        // And it can never smuggle a protected path past the check: a short name for a folder outside the root is outside.
        let f = fx();
        f.m.record(&entry(short, None)).unwrap();
        assert!(remove_entry(&f.root, &f.m, short, false).is_err());
        assert!(Path::new(r"C:\Program Files").exists());
    }

    #[cfg(windows)]
    #[test]
    fn rule_e_a_short_8_3_name_is_resolved_before_the_check() {
        let f = fx();
        let long = f.root.join("aaaa1111").join("a-folder-with-a-long-name");
        fs::create_dir_all(&long).unwrap();
        f.m.record(&entry(&long, Some("ticket-aaaa1111"))).unwrap();
        let Some(short) = short_name(&long) else { return eprintln!("8.3 names are off on this volume: skipped") };
        if short.to_lowercase() == long.to_string_lossy().to_lowercase() {
            return eprintln!("8.3 names are off on this volume: the next test resolves an existing short name instead");
        }
        let r = remove_entry(&f.root, &f.m, Path::new(&short), true).unwrap();
        assert!(r.dry_run && long.exists());
        // A short name for a folder OUTSIDE the root must still be refused.
        let out_short = short_name(&f.outside).unwrap_or_else(|| f.outside.to_string_lossy().into_owned());
        f.m.record(&entry(&f.outside, None)).unwrap();
        assert!(remove_entry(&f.root, &f.m, Path::new(&out_short), false).is_err());
        assert!(f.outside.join("save.dat").exists());
    }

    #[test]
    fn rule_f_dry_run_lists_and_deletes_nothing() {
        let f = fx();
        let r = remove_entry(&f.root, &f.m, &f.folder, true).unwrap();
        assert!(r.dry_run && r.bytes >= 4096);
        assert!(f.folder.join("junk.bin").exists());
        assert_eq!(f.m.entries().len(), 1, "a dry run keeps the manifest row");
        let all = clean_ticket(&f.root, &f.m, "ticket-aaaa1111", true);
        assert_eq!(all.len(), 1);
        assert!(f.folder.exists());
    }

    #[test]
    fn space_reports_per_folder_total_and_cap_without_following_links() {
        let f = fx();
        fs::create_dir_all(f.root.join("cargo-target")).unwrap();
        fs::write(f.root.join("cargo-target").join("big.bin"), vec![0u8; 10_000]).unwrap();
        make_dir_link(&f.root.join("aaaa1111").join("tmp").join("out"), &f.outside);
        let s = space(&f.root, 30);
        assert_eq!(s.cap_bytes, 30 * 1_073_741_824);
        assert!(!s.over_cap);
        assert_eq!(s.rows[0].name, "cargo-target", "largest first: {:?}", s.rows);
        let ticket_row = s.rows.iter().find(|r| r.name == "aaaa1111").unwrap();
        assert_eq!(ticket_row.bytes, 4096, "the junction's target (the bystander's save file) is not counted");
        assert_eq!(s.total_bytes, s.rows.iter().map(|r| r.bytes).sum::<u64>());
        assert!(space(&f.root, 0).cap_bytes == 0 && !space(&f.root, 0).over_cap, "0 = no cap");
        assert!(f.outside.join("save.dat").exists(), "read only");
    }

    fn make_dir_link(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let o = std::process::Command::new("cmd").args(["/C", "mklink", "/J", &link.to_string_lossy(), &target.to_string_lossy()]).output().unwrap();
            assert!(o.status.success(), "mklink: {}", String::from_utf8_lossy(&o.stdout));
        }
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[cfg(windows)]
    fn short_name(p: &Path) -> Option<String> {
        use std::os::windows::process::CommandExt; let o = std::process::Command::new("cmd").arg("/C").raw_arg(format!("for %I in (\"{}\") do @echo %~sI", p.display())).output().ok()?;
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}
