<!-- SPDX-License-Identifier: Apache-2.0 -->
# Licensing

<!-- shared:license_line -->Infantry AI is free under Apache-2.0, all of it: the daemon, protocol, runner, CLI, SDKs, UI core, the apps and every plugin. Build, fork, sell and extend it without copyleft. It runs on BattalionOS, the OS core and shell, which lives in its own repository under MPL-2.0 to protect its integrity, so apps and plugins can rely on a stable base that does not break, with backward compatibility as the promise.<!-- /shared:license_line -->

Not legal advice. The full text is the root `LICENSE` (also `LICENSES/Apache-2.0.txt`); each crate states its license in
the `license` field of its `Cargo.toml`, and each source file carries an SPDX header (`scripts/license-headers.sh`, rules
in `scripts/license-paths.txt`).

## What the license means

**Apache-2.0** is permissive, with a patent grant. Build on it, fork it, sell it, no copyleft. Keep the license and the
`NOTICE` file with what you ship, and mark the files you changed.

## One license (LICENSE-2, owner decision 2026-12-04)

| License | What | Where |
|---|---|---|
| Apache-2.0 | All SuperiorSoft code and docs in this repository: the wire, platform core, runner, mail, scripting, vault, usage, projects, knowledge, plugin host, the daemon and CLI, the SDKs, the harnesses, the board, every official plugin, the React app and the Tauri host | every crate under `rust/`, `superiorSoftLibrary/`, `plugins/`, `app/`, `docs/`, `scripts/`, `docker/`, `.github/` |
| Third party (its own license) | Vendored or bundled code and assets, never relabelled | e.g. `plugins/official/Infantry_Mascot/src/vendor/` (MIT); the full list is `THIRD-PARTY-NOTICES.md` |
| Neither (trademark) | The name Infantry AI, the logo and the emblem | `assets/branding/` |

Until 2026-12-04 the core crates and modules (`infantry-protocol`, `infantry-core`, `infantry-runner`, the daemon, the
CLI and the other core crates; `superiorSoftLibrary/infantryProtocol`, `infantryCore`, `infantryRunner`, `infantry`) were
MPL-2.0. They are Apache-2.0 now, like the rest. BattalionOS, the OS, is MPL-2.0 in its own repository.

## For a plugin author

Your plugin is yours: license it as you like. It compiles against the Apache-2.0 SDK, so no copyleft reaches it. See
[Plugins](plugins/overview.md).

## Trademark and contributions

- The name and logo are not licensed by the license; forks rename. The draft policy is `docs/legal/TRADEMARK.md`.
- Contributions need a CLA: `docs/legal/CLA.md` (individual and corporate).
