<!-- SPDX-License-Identifier: Apache-2.0 -->
# The folder guard (PATH-SCOPE)

Agents work only inside folders the owner allows. The guard (`paths.guard.enabled`, default on) judges every write an
agent makes and every folder a session or process starts in (`SessionPrompter` in
`rust/crates/infantry-daemon/src/compose/prompter.rs`).

## What is allowed

1. The OS files root. Projects live inside it. The launcher gives it to the daemon as `INFANTRY_OS_FILES_ROOT` (the app host
   passes its own value, else the OS's `BATTALION_FILES_ROOT`). Nothing is guessed: with neither set the daemon logs
   `OS files root is NOT set`, allows only the owner's lists, and a refusal says so.
2. The worktree root (`paths.worktreeRoot`, default `<OS root>/Dev/work/worktrees`), where new ticket worktrees are cut.
3. The daemon's own state folder.
4. `paths.allowed` (the owner's list) and `paths.granted` (folders the owner allowed with "Allow this folder for this ticket").

A project folder OUTSIDE the OS root is not allowed on its own. Tickets that began before this model keep their worktrees in
`<repo>/.worktrees`; the one migration switch is `paths.legacyProjectFolders` (off by default): on, every project's own folder
is allowed too. Existing worktrees are never moved.

## Who may change it

`paths.allowed`, `paths.granted`, `paths.guard.enabled` and `paths.legacyProjectFolders` are owner-only (see
`OWNER_ONLY_SETTING_KEYS` in `rust/crates/infantry-daemon/src/compose/settings.rs`): a session, script, hook or MCP call acting
for an agent is refused. Every change is logged by the daemon, and turning the guard off also needs a confirm sentence.

## Cleaning up

The worktree sweep (`rust/crates/infantry-daemon/src/compose/worktree_sweep.rs`, `rust/crates/infantry-projects/src/stale.rs`)
removes a done ticket's merged, clean, idle worktree from `<repo>/.worktrees` AND from the worktree root. Only worktrees
git lists are touched, never by pattern, and a drive or top-level folder is never taken as a worktree root.
