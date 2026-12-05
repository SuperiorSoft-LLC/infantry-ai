// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! The licence line (docs/LICENSE-MAP.md section 1): the Rust port of the Kotlin `LicenseMapGuardTest`.
//!
//! LICENSE-2 (owner 2026-12-04): all SuperiorSoft code in Infantry AI is Apache-2.0. Every crate's Cargo.toml says
//! `Apache-2.0`, and every `.rs` file carries the SPDX header of its crate's licence. (BattalionOS, the OS the app runs
//! on, is MPL-2.0 in its own repository; nothing here is MPL any more, so the old MPL/Apache crossing rules are gone.)
//! The core/feature line is architecture, not licensing: features.rs and the core guards keep it.
use std::path::Path;

use crate::check::{crate_dir, rel_path, Crate};

/// The one licence of every crate in this workspace.
pub const APACHE: &str = "Apache-2.0";

/// `.rs` files with no SPDX header, `(path from rust/, the move that adds it)`. Shrinks only.
pub const HEADERLESS: &[(&str, &str)] = &[];

/// Every crate whose licence is not [`APACHE`], as a human-readable line (empty = clean).
pub fn check_licences(crates: &[Crate]) -> Vec<String> {
    crates
        .iter()
        .filter(|c| c.license != APACHE)
        .map(|c| format!("`{}` has licence `{}`: every crate in Infantry AI is {APACHE} (LICENSE-2)", c.name, c.license))
        .collect()
}

/// The SPDX id of a source text's header (in its first lines), if any.
pub fn spdx_of(text: &str) -> Option<&str> {
    text.lines().take(5).find_map(|l| l.split("SPDX-License-Identifier:").nth(1)).map(str::trim)
}

/// Every `.rs` file whose SPDX header is missing or differs from its crate's licence, minus `headerless`; plus stale
/// `headerless` entries. Paths are reported from `rust_dir`, with `/`.
pub fn check_headers(rust_dir: &Path, crates: &[Crate], headerless: &[(&str, &str)]) -> Vec<String> {
    let mut out = Vec::new();
    let mut missing = Vec::new();
    for c in crates {
        let root = crate_dir(c);
        let mut files = Vec::new();
        rs_files(&root, &root, &mut files);
        for f in files {
            let rel = rel_path(rust_dir, &f);
            let text = std::fs::read_to_string(&f).unwrap_or_default();
            match spdx_of(&text) {
                Some(id) if id == c.license => {}
                Some(id) => out.push(format!("{rel}: SPDX `{id}`, but crate `{}` is `{}`", c.name, c.license)),
                None => {
                    missing.push(rel.clone());
                    if !headerless.iter().any(|(p, _)| *p == rel) {
                        out.push(format!("{rel}: no SPDX header (crate `{}` is `{}`)", c.name, c.license));
                    }
                }
            }
        }
    }
    for (p, why) in headerless {
        if !missing.iter().any(|m| m == p) {
            out.push(format!("stale header-less entry `{p}` ({why}): the file has a header now or is gone, delete the entry"));
        }
    }
    out
}

/// The `.rs` files under `dir`, skipping `target` and any nested crate (a sub-folder with its own Cargo.toml).
fn rs_files(root: &Path, dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            let nested = p != root && p.join("Cargo.toml").exists();
            if !nested && !matches!(e.file_name().to_str(), Some("target" | "node_modules" | ".git")) {
                rs_files(root, &p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn krate(name: &str, license: &str) -> Crate {
        Crate { name: name.into(), manifest_path: format!("/ws/{name}/Cargo.toml"), license: license.into(), deps: Vec::new() }
    }

    #[test]
    fn all_apache_passes() {
        let g = vec![krate("infantry-core", APACHE), krate("infantry-board", APACHE)];
        assert_eq!(check_licences(&g), Vec::<String>::new());
    }

    #[test]
    fn an_mpl_crate_fails() {
        let v = check_licences(&[krate("infantry-core", "MPL-2.0"), krate("infantry-board", APACHE)]);
        assert!(v.len() == 1 && v[0].contains("`infantry-core` has licence `MPL-2.0`"), "{v:?}");
    }

    #[test]
    fn spdx_header_is_read_from_the_first_lines() {
        assert_eq!(spdx_of("// SPDX-License-Identifier: Apache-2.0\n// Copyright"), Some("Apache-2.0"));
        assert_eq!(spdx_of("#![allow(x)]\nfn main() {}"), None);
    }
}
