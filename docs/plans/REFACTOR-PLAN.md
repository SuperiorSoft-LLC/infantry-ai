<!-- SPDX-License-Identifier: Apache-2.0 -->
# REFACTOR-PLAN: duplicated parallel code paths in Infantry AI

Ticket DUP-AUDIT-2 (e8562e84), 2026-11-29. **This is a plan only.** No behaviour was changed to write it.

Owner: "We need to audit the entire application for things like this now." The trigger was the pop-out chat losing
role colours. The pop-out skipped the roles store that the other views load; that was fixed in 947fd0c2c. This page lists
the other places where the same thing is built, loaded or decided in more than one place, and the copies disagree.

**What was audited.** infantry-ai `origin/battalion-os` at 947fd0c2c: `app/shell/src`, `app/packages/*`,
`rust/crates/*`, `rust/plugins/official/*`, the MCP bridge and tools, the CLI and the Lua API. The Kotlin tree
(`superiorSoftLibrary/`, `plugins/`) was not audited. The earlier ARCH-AUDIT-1 (78001940e, `docs/ARCH-AUDIT-2026-11.md`)
covered that tree before the Rust port, so it does not overlap this audit. BattalionOS is audited separately (DUP-AUDIT-1, e3bcc85f).

**How the findings were checked.** Every finding was read in the code. Each one is marked:
- **bug**: the code shows the user-visible effect.
- **suspected**: the effect depends on timing or data, and needs a repro before anyone fixes it (owner rule: no best-guess fixes).
- **dup**: the copies differ, but nothing visible goes wrong.

Line numbers are for 947fd0c2c; where this page and the code disagree, the code wins. Paths are repo-relative, except:
`crates/` = `rust/crates/`, `plugins/` = `rust/plugins/official/`. Bare shell paths (e.g. `session/composer.tsx`) are under `app/shell/src/components/`.

What already shares one path (checked; leave it alone):
- Chat: ChatPanel + Composer.
- Modals: every one uses `AppDialog`; there are no raw `Dialog`/`AlertDialog` and no `window.confirm`.
- Avatars: `AgentAvatar`, `RoleAvatar`, `RoleFace`.
- Markdown parsing: `parseMarkdown`.
- The WebSocket: one connection per window (`app/packages/client/src/connection.ts:43`).
- Ticket start: MCP, the frame and the CLI all reach `Dispatcher::start`.
- Epic base, project config, script run/save/hook, pace.
- Lua `ih.*`: the same `ScriptHost::invoke` as MCP (`crates/infantry-scripting/src/dispatcher.rs:29-65`).

---

## Ranking

The order is by user-visible bug risk, highest first. Each heading carries an ID; the tickets at the end refer to those IDs.

| # | ID | Finding | Kind |
|---|---|---|---|
| 1 | USAGE | Usage override and worker cap: four write paths, three caps, two rules for which start is gated (a0647fe1) | bug |
| 2 | GUARD | Scope, kill, close, restart and delete guards live in one surface only; the other surfaces skip them | bug |
| 3 | COMMENT | `ticket.commented` is not emitted for MCP, CLI or Lua comments, so the comment hooks never fire | bug |
| 4 | POPOUT | Pop-out windows: menu dialogs do nothing, plugin UI is missing, device notices play once per window | bug |
| 5 | SETTINGS | Two settings editors (checkbox shown as text), three change events, a hook on an event nobody sends | bug |
| 6 | PROJECTS | Two project lists in the client; the setup wizard waits on the one that never updates | bug |
| 7 | NOTIFY | Two notification systems; `NotificationHub` ignores every notify setting and quiet hours | bug |
| 8 | ROLES | Roles written by MCP are not pushed; the Roles tab draws colour its own way; `RoleIcon` loads no roles | bug |
| 9 | CREATE | Ticket create: the creator, notify list and project check differ by surface; `projectId` defaults differ | bug |
| 10 | MAIL | Mail sender identity, wake policy and read rules differ by surface | bug |
| 11 | STATUS | "Working", "busy" and status colours are worked out in several places with different rules | bug |
| 12 | PLUGIN-UI | Plugin install and remove have a checked path and an unchecked one; delete confirmation comes in four styles | bug |
| 13 | TEXT | Eight "time ago" helpers ("now ago"), seven refusal banners, hand-built session labels, markdown in only two views | bug (text) |
| 14 | SWAP | Swapping a session's model or role skips the start-allow check | bug |
| 15 | CACHE | Two ticket caches, two harness lists, a scoped settings store with no live updates | suspected |
| 16 | CLI-COPY | Validators, lane-move maths, error text and the plugin-call client are copied into the CLI | dup / suspected |
| 17 | PATHS | The state directory is worked out in 7 places, giving 4 different defaults | suspected |
| 18 | LOG | Three logging mechanisms; runner errors never reach the daemon log | suspected |

---

## 1. USAGE: usage override and worker cap (a0647fe1)

There is **one store**. PACE-UNIFY-1 (5c0bedb3b, 2026-11-27) moved `usage.overrides`, `usage.pacing` and `usage.manual`
into the daemon settings table. This is tested in `crates/infantry-daemon/tests/all/usage_one_source.rs`.

What the owner saw comes from the paths around that store, not from two stores:

**1a. Four write paths, and only one pushes the new state (bug).**

| Path | Location | Pushes `usage_report` to every client? | Role gate? |
|---|---|---|---|
| MCP `infantry_usage_override` | `crates/infantry-daemon/src/compose/agent_tools.rs:569-579` → `crates/infantry-usage/src/service.rs:265-294` → `config.rs:184` | no | yes (`service.rs:266-269`, `usage.overrideRoles`) |
| WS `usage_set` (UI dialog, `app/packages/client/src/stores/usage.ts:187-193`) | `crates/infantry-usage/src/unit.rs:69-72` → `service.rs:165-168` | no (replies to the sender only) | no (`_ctx` is ignored) |
| CLI `infantry usage override` | `crates/infantry-cli/src/cli/usage_settings.rs:115-133,178` (sends `usage_set`) | no | no |
| `settings_set usage.*` (Lua `usage-governor.lua:96`, `infantry_settings_set` through `plugins/Infantry_Settings/daemon/src/lib.rs:137-150`) | `crates/infantry-daemon/src/compose/settings.rs:195-202` | yes (`settings.changed` → `service.rs:368-373`) | no (no `usage.*` key is in `OWNER_ONLY_SETTING_KEYS`, `settings.rs:28-41`) |

`UsageSettingsStore::set` (`settings.rs:323-325`) calls `SettingsUnit::set`, which emits nothing.

The UI's usage store only changes when a `usage_report` frame arrives (`app/packages/client/src/stores/usage.ts:144-153`).
The Override dialog fills its field from that cached report (`app/shell/src/components/usage/usage-dialogs.tsx:83`, placeholder "none" at `:113`).
**Effect:** after an MCP override, the dialog says "none" until the next refresher tick or the next worker turn edge.

**1b. "No-limit override" and "no override" look the same in the dialog (bug).** A `value=none` override stores
`workers: null`, and the dialog draws that as an empty field. The `until` time is never shown (`usage-dialogs.tsx:83`).

**1c. Three worker caps, and only one of them gates a start (bug).**
- **The gate:** `pacing_refusal` (`crates/infantry-board/src/dispatch.rs:376`) → `crates/infantry-daemon/src/compose/adapters.rs:394-400` → `UsagePacing::check` (`crates/infantry-usage/src/pacing.rs:211-218`).
- **Project `laneCaps`** (UI: `app/packages/client/src/stores/projects.ts:109`) only feeds `lane()` (`adapters.rs:357-358`, `dispatch.rs:310`).
- **`lanes.maxInProgress`**, when unset, falls back to `pacing_allowance` (`adapters.rs:162-169`). That returns the largest allowance of *any* meter, not the meter the ticket spends.
- **`limits.workers.maxParallel`** is never read in Rust; only the Lua scripts read it (`worker-cap.lua`, `lane-one-worker.lua:34`, `usage-governor.lua`).
- **Floors of 1 that no rule `maxWorkers` lifts:** the hard stop and "≥90% and ahead of pace" (`pacing.rs:94-97`), and an unknown reading, which uses `limits.pacing.unknownWorkers` with default 1 (`pacing.rs:238`, `crates/infantry-usage/src/config.rs:143-148`).
- The refusal says "(rule)" whenever no override is set (`pacing.rs:285`).

**Effect:** the owner's "max workers 3" in the UI did not lift "allowance 1 (rule)".

**1d. Whether a start is gated depends on which surface started it (bug).** The rule is `dispatch.rs:378`: a start over
the allowance only gets a warning when `origin == Move && started_by.is_none()`; every other start is refused.

| Surface | Result |
|---|---|
| UI drag or `ticket_start` (`crates/infantry-board/src/unit.rs:154,167`) | `started_by` is `None` for the owner → warning only |
| MCP `infantry_ticket_start` (`crates/infantry-board/src/tools.rs:43-45,346`) | `Some("owner")` → refused |
| `infantry_spawn` with a ticket (`agent_tools.rs:354`) | `Some("owner")` → refused |
| Resume restart (`dispatch.rs:1492-1500`) | never gated |

**Effect:** the same owner start is refused through MCP but allowed by dragging in the UI.

**1e. The default end time is computed three times (suspected).**
- `service.rs:282-286`: reset time, else 2 hours.
- `app/packages/client/src/stores/usage.ts:190`: the same, from the UI clock.
- `usage_settings.rs:19-20,121-127`: the same, from a fresh `usage_get`.

With `hours ≤ 0`, MCP falls back to the default, but the CLI sends a time in the past and is refused.

**Shared design.** `UsageService` owns override writes:
- `UsageService::override_allowance(meter, value, hours, actor)` does the parsing, the default end time, the role gate and `publish_report()`.
- `usage_set` routes its override fields through it.
- `settings_set` on `usage.*` either goes through `UsageConfig` validation or is refused.
- One `effective_worker_cap(project, role, meter)` in `infantry-usage` is read by both `lane()` and `pacing_refusal`.
- `Dispatcher::start` takes an explicit `Actor` (Owner, Agent or Automation) instead of reading meaning from `started_by.is_none()`.

**Risk.** Medium. Pacing decides whether workers start, so a wrong change can start too many workers or none. Keep each
step additive and keep `usage_one_source.rs` plus the `infantry-usage` unit tests green.

## 2. GUARD: guards that live in one surface only

| Operation | Guarded in | Not guarded in | Effect |
|---|---|---|---|
| spawn depth, no self-kill, project scope | `crates/infantry-daemon/src/compose/scope.rs:119-166`, run only for plugin frames (`compose/plugins.rs:669`) | MCP `infantry_spawn` (`agent_tools.rs:345-376`); the bridge's `maxDepth`/`maxSpawns`/`clientKey` (`crates/infantry-cli/src/tools.rs:401-412`) are dropped at `compose/tools.rs:346-361` | the MCP server promises "depth, concurrency and kill-scope guardrails"; MCP and CLI callers get none of them (bug) |
| kill | MCP `agent_tools.rs:398-404` (own rule: `same_project` is true when the caller has no project; `pm()` trusts the role the client claims) | WS `kill`/`session_delete`/`session_restart` (`crates/infantry-daemon/src/sessions.rs:988-1014`; only the owner-session guard in `server.rs:274-281`) | `infantry kill <id>` from any agent's shell kills any non-owner session (bug) |
| delete an in_progress ticket | MCP `crates/infantry-board/src/tools.rs:566-575` | `ticket_delete` frame (`unit.rs:200-202`) → `Board::delete` (`board.rs:564-573`), no status check | deleting from the UI removes a running ticket; an orphaned worker is suspected (bug) |
| a worker closing or restarting its own ticket | MCP `tools.rs:366-368`, `:386-388` | `ticket_close`/`ticket_restart` frames (`unit.rs:177-192`) → `Dispatcher::close`/`restart` (`dispatch.rs:1373`, `:1451`); the CLI sends them with the worker's own session id (`crates/infantry-cli/src/cli/cmd_ticket.rs:860-862`, `:886-888`) | `infantry ticket close <own>` gets past the rule (bug) |
| project on create or board read | `scope.rs:127-133` | MCP `infantry_ticket_create` and `infantry_board` (`tools.rs:227`, `:501-506`) | a cross-project write (bug) |

**Shared design.**
- Each rule moves to the function that does the work: `Board::delete`, `Dispatcher::close`/`restart`.
- One `scope::authorize(op, caller_record, target)` is called by `ToolsUnit`, `server::answer` and `frame_request`. It takes the role from the session record, not from what the client claims.

**Risk.** Medium-high. Tightening a guard can refuse a flow the PM relies on today. Ship each guard on its own and say
in the done comment what now gets refused.

## 3. COMMENT: `ticket.commented` is not emitted for most comments

`ticket.commented` is emitted only in two places:
- `LocalOrchestrator::comment_add` (`crates/infantry-board/src/local.rs:109-113`).
- `Dispatcher::comment_waking` (`dispatch.rs:1185-1196`).

`Board::comment_add` (`board.rs:895`) and `CommentStore::add` emit nothing. These paths call `Board::comment_add` directly, so they never emit:
- MCP `infantry_ticket_comment` (`tools.rs:432`).
- The CLI `ticket comment` (`cmd_ticket.rs:1612`, through the MCP tool).
- Lua `ih.comment`.
- `worktree_sweep.rs:140`.

**Effect (bug):** the bundled hooks `needs-owner-alert.lua` and `worker-issue-wake.lua` (`on="ticket.commented"`) never fire for agent comments.

**Shared design.** `Board::comment_add` takes the bus, or every caller goes through `Dispatcher::comment_add`, which emits.
**Risk:** low-medium. The hooks start firing, so expect more PM wakes; watch the WAKE settings.

## 4. POPOUT: pop-out windows mount less than the main window

Every window loads `app/shell/src/main.tsx`. A pop-out mounts only `ChatPanel` and `ToastHost`
(`app/shell/src/components/session/popout-view.tsx:16-18`). Any store whose loader or host is mounted elsewhere is missing from it.

- **4a. Menu dialogs do nothing (bug).**
  - The Composer tools call `openSessionDialog("swap"|"limit"|"delete"|"restart")` and `ui.set("dialog","new-agent")` (`app/shell/src/components/session/composer.tsx:261-284`).
  - The hosts that draw those dialogs are mounted only in the main window: `SessionDialogs` (`session-view.tsx:50`) and `DialogHost` (`layout/app-shell.tsx:85`).
  - In a pop-out, "Switch agent", "Max context", "Remove agent", "Restart session" and "New agent" do nothing.
- **4b. No plugin UI (bug).**
  - `pluginsStore().refresh()` runs only from `usePluginsLoaded` (`app/shell/src/plugins/use-plugins.ts:32-37`), which is mounted by `app-shell.tsx:40`, `layout-host.tsx:148` and `bootstrap.tsx:34`.
  - It re-reads on `ready` only when it is already loaded (`app/packages/client/src/stores/plugins.ts:362-364`).
  - So a pop-out gets no plugin chat cards (`chat-cards.tsx:124`), no message or composer actions (`chat-extras.tsx:145`, `composer.tsx:290,470`) and no plugin CSS.
- **4c. Device notices repeat once per window (bug).**
  - `ToastHost` is mounted in the main window (`app-shell.tsx:82`) and in every pop-out (`popout-view.tsx:18`).
  - Each copy toasts, plays the sound and sends `notify_ack` as `desktop` (`app/shell/src/components/layout/toast-host.tsx:16,33-47`).
  - With two pop-outs open, one notice plays three times.
- **4d. Theme and UI scale do not follow across windows (bug).**
  - `app/shell/src/state/ui-state.tsx:50-56,71-77` reads `infantry.theme`/`infantry.uiScale` once and has no `storage` listener.
  - `app/shell/src/plugins/preferences.ts:33-35` does have one.
- **4e. The composer may show "Syncing…" for good (suspected).** `useSyncing` needs `projectsStore.loaded` (`app/shell/src/daemon/agents.ts:134-139`), and nothing in a pop-out calls `useProjectsLoaded`.

**Shared design.**
- One `WindowBootstrap` that each window mounts: roles (already done by `useRolesLoadedOnce`, 947fd0c2c), projects, plugins, the dialog hosts, and a notice host. The notice host plays device notices in the main window only; pop-outs show code toasts only.
- Theme and scale move into the `preferences.ts` store.

**Risk:** low. Each piece is additive in the pop-out window.

## 5. SETTINGS: two editors, three change events

- **5a. Two field editors (bug).**
  - `ConfigCard` (`app/shell/src/components/settings/config-card.tsx:21-41`) uses zod per type: `checkbox`, `number`, `select`, `multiSelect`, `text`.
  - `ScopedRow` (`app/shell/src/components/panels/settings-page.tsx:33-63`) tests `field.type === "boolean"`. Manifests declare `checkbox` (e.g. `plugins/Infantry_Chat/module.json:34`, `chat.cards`, scope `device`), so an on/off setting becomes a text box and saves the string "true". It has no min/max/pattern checks and no `multiSelect`.
  - Its filter at `:101` (`f.scope && f.scope !== "app"`) also lists `daemon`- and `device`-scoped fields as if they could be set per project, role or session.
- **5b. Three change signals (bug).**
  - `settings_set` emits `settings.changed` (`crates/infantry-daemon/src/compose/settings.rs:18,201`).
  - `config_set` publishes only the `config_changed` frame (`compose/config.rs:150-162`).
  - `SettingsUnit::set` (used by the usage store) emits nothing.
  - Script hooks match the singular `setting.changed` (`crates/infantry-scripting/src/hooks.rs:914`), which nothing emits, so `worker-cap.lua`'s hook never fires.
  - Net effect: a `usage.*` key saved in the Settings dialog does not refresh the Usage panel, and an MCP write does not update an open Settings dialog.
- **5c. MCP `infantry_settings_set` is refused for the owner on owner-only keys (bug).** It reaches the daemon as a plugin frame sent as a non-owner (`compose/plugins.rs:682-687`; Infantry_Settings `module.json` declares no `ownerFrames`). The same key saved from the UI is accepted.
- **5d. The scoped client store never re-reads (suspected).**
  - `scopedStore` (`app/packages/client/src/stores/panels.ts:221-233`) sends a one-off `settings_get`, keyed by key only, not by target. `settingsStore` uses `config_get` with live `config_changed` pushes (`stores/settings.ts:124-146`).
  - `useStaleRunningMinutes` sends one `settings_get` per `AgentCard` (`agent-card.tsx:63`).
- **5e. Per-key scope is decided per reader (suspected).**
  - `UsageSettingsStore::get` reads app scope only (`settings.rs:320-322`), while `lanes.maxInProgress` uses scoped `resolve` (`adapters.rs:362`).
  - So a project-scoped `usage.pacing` is stored and shown but ignored.

**Shared design.**
- One daemon `Settings::write(key, value, scope, actor)` that checks, stores, and emits both `config_changed` and one canonical bus event. Hooks accept the old singular name as an alias.
- One field renderer, `ConfigCard`'s, reused by `ScopedRow`.
- One client settings store keyed by (key, target) that re-reads on `config_changed`.

**Risk:** medium. Settings touch every feature; land the event change first and keep the alias.

## 6. PROJECTS: two project lists in the client

- **The daemon store list** (`app/packages/client/src/store.ts:466-473`) is replaced only by a full `projects` frame.
- **`projectsStore`** (`app/packages/client/src/stores/projects.ts:428-458`) also handles the single `project` frame and `project_deleted`.
- The daemon answers `project_save` with a single `project` frame (`crates/infantry-projects/src/units.rs:120-126`).

**6a. The setup wizard's first agent does not start on a fresh install (bug).** `setup-wizard.tsx:225-248` waits for
`useDaemon(s => s.projects)` to contain the new project, and that list never changes until a reconnect.

**6b. Stale project names and missing projects in pickers (bug).** These read the stale list:
- `Agent.projectName` (`daemon/agents.ts:111`, shown at `agent-card.tsx:117`).
- Epics/Pods (`board-panels.tsx:20,88`).
- `ProjectPicker` (`panels/parts.tsx:42`).
- `settings-page.tsx:88`, `notifications-card.tsx:48`, `resume-body.tsx:18`.

**6c. Three rules for "the current project" (bug).**
- The title bar, sidebar and composer use `projectsStore.currentId`.
- Epics/Pods and Resume use `projects[0]` (`board-panels.tsx:18-24`, `resume-body.tsx:18`).
- Each window picks `list[0]` for itself (`projects.ts:436`), and the choice is not persisted.

**Shared design:** `projectsStore` is the only project list, and its `currentId` is shared across windows; the daemon store copy is removed after its readers move.
**Risk:** low-medium.

## 7. NOTIFY: two notification systems

- **`NotifyService`** reads `notify.enabled`, `notify.quietHours`, the sounds and the queue live (`crates/infantry-daemon/src/compose/mod.rs:377-394`). The board's `notify_owner` uses it (`adapters.rs:247-256`).
- **`NotificationHub`** is built with `NotificationSettings::default` (`mod.rs:403`):
  - `NotificationSettings::of`, which reads `notifications.*` (`crates/infantry-mail/src/notify/hub.rs:146-170`), is never called.
  - `minute_of_day` is always `None` (`hub.rs:220-221`), so there are no quiet hours.
  - `infantry_notify`, `infantry_notification_post` (`agent_tools.rs:723-779`) and milestone notices (`mod.rs:410-420`) post here.
  - The two tools also build the `Notification` differently: `notify` takes any level, `notification_post` refuses a bad one, and their `sessionId`/`source` defaults differ.

**Effect (bug):** `notify.enabled=false` and quiet hours do not silence agent or script notices, and there are two quiet-hours keys.
**Shared design:** one `infantry-mail` notify facade that reads its settings live; `infantry_notify` delegates to `notification_post`.
**Risk:** medium. People may rely on agent notices arriving during quiet hours today.

## 8. ROLES

- **8a. Roles written by MCP are not pushed (bug).**
  - MCP `infantry_role_create/update/delete` (`crates/infantry-knowledge/src/tools.rs:140-195`) call `roles.save`/`delete` without the `push(...)` the frames do (`crates/infantry-knowledge/src/unit.rs:166-173,244-252`). The UI role list goes stale.
  - The frames apply no agent restriction. MCP blocks only name, color, icon and mcp (`tools.rs:143-146`), so an agent can change `tools`. `tools` is the AR-8 allow-list (`compose/tools.rs:276-281`), so widening it is a suspected escalation.
- **8b. The Roles tab draws colour its own way (bug).**
  - `app/shell/src/components/roles/roles-tab.tsx:117-119` uses `r.color` and ignores `avatar.color`/`avatar.url`. Everywhere else uses `roleFaceColor` = `avatar.color ?? color ?? "#6b7cff"` (`agents/agent-avatar.tsx:32-37`).
  - The editor pre-fills `"#5b8def"` (`:69`, `:302`) and always saves `color` (`:252`), so open-and-save changes a colourless role's avatar from `#6b7cff` to `#5b8def`.
  - Also: `agent-card.tsx:106` hard-codes the role label tone (`pm` → warn), and `session-header.tsx:33` uses `Chip tone="red"` for the role.
- **8c. `RoleIcon` reads roles without loading them (bug, same class as 947fd0c2c).** `app/shell/src/components/agents/role-icon.tsx:29-31`, used by `board/ticket-card.tsx:104`. On a phone or narrow layout with the sidebar closed, ticket cards show the fallback icon.

**Shared design:**
- `Knowledge::role_write(req, caller)`: the caller policy plus a push, used by the frame and MCP.
- `RoleAvatar` and `DEFAULT_ROLE_COLOR` in the Roles tab; `useRolesLoadedOnce()` in `RoleIcon`.

**Risk:** low, except the `tools` policy change.

## 9. CREATE: ticket create and `projectId` defaults

- **9a. The creator is recorded by one surface only (bug).**
  - MCP create does `board.save` and then `record_creator` (`crates/infantry-board/src/tools.rs:224-235`).
  - The UI `ticket_save` frame and the CLI (`cmd_ticket.rs:373-376,516-536`) never record a creator. The CLI adds a notify entry afterwards, which creates the meta row with creator `unknown` (`crates/infantry-board/src/comments.rs:249-251`).
- **9b. Only the CLI checks that the project exists (bug).** The CLI refuses an unknown project (`cmd_ticket.rs:499-503`). MCP and `Board::save` (`board.rs:344-350`) accept any id, so a typo makes a phantom project.
- **9c. `projectId` defaults (bug).**
  - The MCP bridge: `.infantry` config > `INFANTRY_PROJECT_ID` > the folder's registered project (`crates/infantry-cli/src/main.rs:195-200`).
  - The CLI: `--project` > env only (`cmd_board.rs:102-107`).
  - The daemon tools: the client's project, else the session's (`agent_tools.rs:195,221-223`).
  - So in a registered folder with no env var, `infantry ticket create` files the ticket with no project.
  - Related: CLI `ticket update --epic` resolves the epic in the flag/env project, not the ticket's (`cmd_ticket.rs:571-573`).
- **9d. `epicId` (bug).** Create now accepts `epic` or `epicId` (`tools.rs:229`), so the old "create ignores epicId" note is out of date. Update reads only `epic` (`tools.rs:296`; schema `tools.json:175-178`, `additionalProperties:false`).

**Shared design:**
- `Board::create(req, creator, notify)` validates the project and records the creator; all three surfaces use it.
- One daemon `resolve_project(caller)`.
- One epic-argument parser.

**Risk:** low.

## 10. MAIL: sender identity, wake policy and read rules

**Sender with no session.**

| Surface | Sender | Location |
|---|---|---|
| MCP | `"system"` (counted as automation, `message.rs:267-268`) | `agent_tools.rs:411` |
| CLI | `"user"` | `cmd_mail.rs:101` |
| WS | `"owner"`, but a non-empty `from` in the payload wins | `crates/infantry-mail/src/mail/unit.rs:61-63,93-95` |
| HTTP `/mail/send` | unchecked `from` from the body | `crates/infantry-mail/src/mail/http.rs:38-46` |

**Wake policy.** WAKE-2 `kind` and `role@project` scoping exist in MCP only (`agent_tools.rs:429-461`).

**Read.** MCP refuses "not yours" (`agent_tools.rs:489-494`). The `mail_read` frame (`unit.rs:106-114`) and HTTP
`/mail/read` (`http.rs:58-67`) mark any message read for anyone, so a third party reading it hides it from the recipient's unread list.

**Effect (bug):** the owner's own MCP mail is treated as a daemon notice, and reads by others clear the recipient's unread state.
**Shared design:** `MailRouter::send_as(caller, req)` and `MailRouter::read_as(caller, id)`.
**Risk:** low-medium.

## 11. STATUS: working, busy, status colour

**11a. Three status colour maps (bug, visual).**
- `app/packages/ui/src/blocks/status-dot.tsx:6-14`: working green, idle blue.
- `agents/agent-card.tsx:41-49`: working blue, idle grey.
- `session/session-header.tsx:34`.

A sidebar card shows a green dot next to a blue "working" chip.

**11b. Two "working" counts (bug).**
- The "Working" counter uses `useAllAgentList()` (all projects plus the Assistant; `sidebar-counters.tsx:32`, `daemon/agents.ts:172-180`).
- The sidebar uses `useAgentList()` (`agents.ts:156`).
- `global-workers.tsx:24` counts only `working`.

"Working 3" can sit above one running agent.

**11c. "Busy" in the chat (bug).**
- `chat-panel.tsx:68` sets `busy = status === "working"`. `statusOf` returns `needs-input`/`waiting` first (`daemon/agents.ts:19-21`), but `isRunning` counts `turnActive` and `WAITING_INPUT` (`app/packages/client/src/wire.ts:241-243`).
- During such a turn, "Stop turn" is disabled (`composer.tsx:474`) and Enter sends instead of queueing (`:316-317,478`).
- `chat-extras.tsx:110` has a third running rule.

**11d. Daemon: two worker counts (suspected).** Pacing counts Starting/Busy ticket sessions (`adapters.rs:43-47`). The lane counts every in_progress ticket, including idle ones (`dispatch.rs:253-298`). An idle worker frees a pacing slot but holds a lane slot.

**Shared design:**
- The client uses `isRunning(record)` for behaviour and `statusOf` for display only, with one status-to-tone map exported next to `StatusDot`.
- The daemon has one worker census in the dispatcher, shared with usage.

**Risk:** low on the client; medium for the daemon census.

## 12. PLUGIN-UI: plugin install and remove; delete confirmation

**12a. Plugin install and remove (bug).**
- Browse and Update go through `ApprovalDialog` (`plugins/plugin-sources.tsx:31-60`), which shows grants and signature.
- The optional-member switch calls `install(o.id)` directly (`plugins/plugin-manager.tsx:43`): no grants shown, no signature check.
- Optional-member "Remove" (`:84`) has no confirm, while other plugins use `UninstallDialog` (`:95`).

**12b. Delete confirmation in four styles (bug).**
- **No confirm:**
  - roles: `roles-tab.tsx:190,273`
  - skills: `library/skills-tab.tsx:182`
  - prompts: `library/prompts-tab.tsx:115`
  - notes: `knowledge/notes-tab.tsx:290`
  - run commands: `run/run-tab.tsx:239`
  - scripts: `scripts/scripts-tab.tsx:242`
- **Click twice:** `board/ticket-dialog.tsx:89`, `board/archive-dialog.tsx:136`.
- **Modal:** `session-actions.tsx:59`, `plugin-sources.tsx:187`, `service-panels.tsx:416`.
- **Typed confirmation:** `layout/project-picker.tsx:291`.

A click deletes a role, skill or script with no way back.

**Shared design:** the optional-member switch opens `ApprovalDialog`, and a kit `ConfirmDialog` built on `AppDialog` is used for every delete.
**Risk:** low.

## 13. TEXT: time, refusal banners, session labels, markdown

**13a. Eight "time ago" helpers.**
- `app/packages/ui/src/lib/time.ts:5` ("now", "5m", no "ago")
- `shell/src/daemon/agents.ts:50`
- `git/git-tab.tsx:44`
- `mail/mail-tab.tsx:21`
- `mail/decision-card.tsx:11`
- `settings/notifications-card.tsx:25`
- `usage/attention-panel.tsx:13`
- `packages/client/src/stores/host-stats.ts:40`

Bugs:
- `scripts/scripts-tab.tsx:200,338` appends " ago" to the kit `ago`, giving **"last now ago"** and **"now ago"**.
- `panels/service-panels.tsx:208`: "Showing the list from 5m."
- `dialogs/resume-body.tsx:63`: "5m · 12 KB".

**13b. Refusal banners.** The kit `RefusalBanner` (`packages/ui/src/blocks/refusal-banner.tsx`) is copied seven times:
- `board-dialog.tsx:126`
- `mail-tab.tsx:98`
- `declared-settings.tsx:78`
- `providers-panel.tsx:36`
- `attention-panel.tsx:37`
- `usage-panel.tsx:66`
- `session-actions.tsx:44`

There are also about 20 bare `role="alert"` lines. This is cosmetic (dup).

**13c. Session labels.** The sidebar uses `id.slice(0,8)` (`daemon/agents.ts:94`), but `board/ticket-notify.tsx:54` uses `slice(-8)`, so the same session shows a different id. `settings-page.tsx:114`, `notifications-card.tsx:115` and `session-actions.tsx:52` ignore the display name (bug).

**13d. Attention items are drawn twice (bug).** `usage/attention-panel.tsx:59-76` shows the raw `inbox:<kind>` and an "Acknowledge" button. `settings/notifications-card.tsx:150-166` strips the prefix and shows "Mark read".

**13e. Markdown (suspected).** `Markdown` (`session/markdown.tsx:139`) is used only by `transcript-items.tsx:50` and `ticket-comments.tsx:51`. These show raw `**` and code fences:
- mail body: `mail-tab.tsx:210`
- ask-the-owner: `decision-card.tsx:27`
- in-chat prompt: `prompt-cards.tsx:95`
- notes: `notes-tab.tsx:329`

**Shared design:**
- One `ago()` in `@infantry/ui` that returns "5m ago".
- `RefusalBanner` everywhere.
- `useAgent(id).name`/`.sessionId` for labels.
- One attention-row component.
- `Markdown` for agent-written text.

**Risk:** low.

## 14. SWAP: a model or role swap skips the start-allow check

- Every new session goes through `new_record`, which runs `start_allow::check` (`crates/infantry-daemon/src/sessions.rs:1144-1148`).
- `swap_session` changes `rec.model`/`rec.role` in place without it (`crates/infantry-daemon/src/sessions/lifecycle.rs:448-455`).
- A ticket worker swapped to another provider also changes which usage meter it spends, with no pacing check.

**Shared design:** a `validate_executor(model, role, provider)` used by both. **Risk:** low.

## 15. CACHE: client caches with different update rules (suspected)

- **Tickets.**
  - The daemon store merges `tickets` and never drops an entry, and it ignores `ticket_delete` (`store.ts:458-466`).
  - The board store replaces the map and removes deleted tickets (`stores/board.ts:196-201,258`).
  - Agent status "review" reads the daemon copy (`daemon/agents.ts:17-26,89`), while the "To review" counter reads the board copy (`sidebar-counters.tsx:28`).
- **Harness list.**
  - `launcherStore` asks `providers`/`models` once per window and never re-asks after reconnect (`stores/launcher.ts:60-80`).
  - `runnerStores("local")` re-asks (`shell/src/daemon/runner-stores.ts:40-53`).
- **`boot_progress`** is requested twice with separate listeners (`main.tsx:33-53` and `stores/bootstrap.ts:51`). Harmless.

**Shared design:** the board store owns tickets, and one harness store per runner re-asks on `ready`. **Risk:** low.

## 16. CLI-COPY: logic copied into the CLI (dup / suspected)

- **Validators:**
  - `parse_effort`: `crates/infantry-board/src/board.rs:683` and `crates/infantry-cli/src/cli/cmd_board.rs:571`.
  - `runner_problem`: `board.rs:669` and `cmd_board.rs:626`.
  - Context-limit parsing, three times: `crates/infantry-board/src/tools.rs:96`, `cmd_board.rs:584`, and `compose/settings.rs:66`, which clamps where the others refuse.
  - The role pattern: `cmd_ticket.rs:67-83` vs `board.rs:660-666`. The CLI cannot clear a role with `--role ""`.
- **Lane-move maths:** MCP (`board/tools.rs:309-339`) vs the CLI (`cmd_ticket.rs:930-1000`). They only match when positions are contiguous (suspected).
- **Error text:**
  - `infantry_spawn` with a ticket formats `{e:?}` (`agent_tools.rs:351,355`), so the user sees `Refused("…")`.
  - The CLI tests for `"Unknown tool:"` (`cmd_ticket.rs:1614`, `tools_cmds.rs:25`), which the Rust daemon never sends (`compose/tools.rs:264`).
- **The plugin-call client is copied three times:** `cli/tools.rs:388`, `cli/plugin_tools.rs:22-65`, `cmd_ticket.rs:1550-1581`.

**Shared design:**
- Export the board validators, and have the CLI call them or rely on the daemon's refusal.
- `Dispatcher::move_relative`.
- One `OrchError` → text mapper.
- One CLI `plugin_tools::call`.

**Risk:** low.

## 17. PATHS: the default state directory (suspected)

| Location | Default |
|---|---|
| `crates/infantry-cli/src/cli/mod.rs:208-221` | `LOCALAPPDATA/SuperiorSoft/InfantryAI-Rust`, else `~/.infantry-rust` |
| `crates/infantry-cli/src/target.rs:51-56` | `~/.infantry` (patched over by `rust_env`, `cli/mod.rs:226-229`) |
| `crates/infantry-distribution/src/lib.rs:43-49` | like the CLI, but uses `USERPROFILE`/`HOME` |
| `crates/infantry-daemon/src/phone.rs:134-141` | `LOCALAPPDATA` only (`None` on Linux); `XDG_DATA_HOME` |
| `crates/infantry-migrate/src/lib.rs:58-64` | `~/.local/share/SuperiorSoft/InfantryAI-Rust` on non-Windows |
| `crates/infantry-usage/src/config.rs:278-290` | recomputed to decide whether usage polling is on by default |

On Linux, a migrated state dir is not the default dir, so usage polling defaults to off there.
**Shared design:** `infantry_core::paths::default_state_dir(env)`. **Risk:** low on Windows; test Linux paths.

## 18. LOG: logging (suspected, low)

- Most of the daemon logs through `infantry_core::ilog!` (`crates/infantry-core/src/log.rs:149,182`).
- These use raw `eprintln!`:
  - `crates/infantry-runner-link`: `process.rs:166,242,248,285`, `store.rs:73-74`, `server.rs:163`.
  - `crates/infantry-runner-local/src/lib.rs:263`.
- Side channels:
  - the `health::record_notice` ring (`crates/infantry-daemon/src/health.rs:596-602`);
  - the separate `events.jsonl` and `panics.log` files (`health.rs:21,37`);
  - `UsageDeps.log` adds a hand-made `[infantry]` prefix (`crates/infantry-usage/src/service.rs:42,126`).

Runner errors never reach `infantry-ai.log`.
**Shared design:** `ilog!` everywhere, with a sink the runner binaries install. **Risk:** low.

---

## Refactor tickets, in order

Rules for every ticket below:
- Each one is small, additive and testable on its own, and takes no feature away.
- A guard that starts refusing a flow names that flow in its done comment.
- Each bug ticket reproduces first on a test daemon (`scripts/test-daemon.sh`, a 189xx port, a temp state dir) and records the steps.
- Tests named under "stay green" must still pass. New tests are listed per ticket.

| # | Ticket | Finding | Change | New test | Stay green |
|---|---|---|---|---|---|
| 1 | USAGE-PUSH-1 | 1a | `override_allowance` and `UsageService::set` call `publish_report()` after `apply` | daemon test: MCP override → a second client receives `usage_report` with `override` set | `usage_one_source.rs`, `infantry-usage` unit tests |
| 2 | USAGE-DIALOG-1 | 1b | the Override dialog shows "no limit until <time>" vs "none", and who set it if known | vitest on `usage-dialogs` | `app` usage store tests |
| 3 | USAGE-GATE-1 | 1a, 4 of GUARD | the `usage.overrideRoles` gate moves into `UsageConfig::apply(req, actor)`; `usage_set` passes the connection actor; `settings_set usage.*` is validated | owner allowed, worker refused, on all four paths | as #1 |
| 4 | USAGE-ACTOR-1 | 1d | `Dispatcher::start` takes an `Actor`; an owner start through MCP gets the same rule as a UI drag | MCP owner start over allowance → warning, not refusal | `infantry-board` dispatch tests |
| 5 | USAGE-CAP-1 | 1c | one `effective_worker_cap(project, role, meter)` read by `lane()` and `pacing_refusal`; `maxInProgress`'s fallback uses the ticket's meter | cap from laneCaps and override both reach the gate | `infantry-usage` pacing tests, board lane tests |
| 6 | USAGE-UNTIL-1 | 1e | the daemon owns the default end time; the UI and CLI send `hours?` only; `hours ≤ 0` means default | CLI with `hours 0` is accepted | `usage_settings` CLI tests |
| 7 | COMMENT-EVENT-1 | 3 | `Board::comment_add` (or a `Dispatcher::comment_add` every caller uses) emits `ticket.commented` once | MCP, CLI and Lua comments each emit exactly one event; `comment_waking` does not emit twice | board comment tests, scripting hook tests |
| 8 | GUARD-DELETE-1 | 2 | the in_progress refusal moves into `Board::delete` | `ticket_delete` frame on an in_progress ticket is refused | board tests |
| 9 | GUARD-CLOSE-1 | 2 | the worker-self close/restart guard moves into `Dispatcher::close`/`restart` | worker session closes its own ticket via the frame → refused; owner/PM allowed | dispatch tests |
| 10 | GUARD-SCOPE-1 | 2 | `scope::authorize` called from `ToolsUnit` and `server::answer` for spawn/kill/project; the role comes from the session record; the bridge's `maxDepth` is honoured | depth over the limit refused over MCP; cross-project kill refused over WS | `scope.rs` tests, conformance kill tests |
| 11 | POPOUT-DIALOGS-1 | 4a | `PopoutView` mounts `SessionDialogs` and `DialogHost` (or the dialogs move into `ChatPanel`) | vitest: the swap tool in a pop-out opens the dialog | composer tests |
| 12 | POPOUT-PLUGINS-1 | 4b | `uiPluginsStore` triggers `pluginsStore().refresh()` on link open in every window | pop-out gets slot fills | plugin store tests |
| 13 | POPOUT-NOTICE-1 | 4c | device-push sound/ack only in the main window; pop-outs show code toasts | two hosts → one ack | toast tests |
| 14 | POPOUT-PREFS-1 | 4d | theme and UI scale move into the `preferences.ts` store with its `storage` listener | storage event changes theme | ui-state tests |
| 15 | POPOUT-PROJECTS-1 | 4e, 6 | `projectsStore` loads itself on link open; the setup wizard, pickers and `Agent.projectName` read `projectsStore`; the daemon store copy is removed last | a `project` frame alone shows in every picker; the wizard proceeds after `project_save` | projects store tests, setup wizard tests |
| 16 | PROJECTS-CURRENT-1 | 6c | Epics/Pods and Resume use `projectsStore.currentId`; the current id is persisted per device | vitest | as #15 |
| 17 | SETTINGS-EVENT-1 | 5b, 5c | one `Settings::write` emits `config_changed` and the canonical bus event; hooks accept `setting.changed` as an alias; the owner's MCP client is treated as owner | a `config_set` of `usage.pacing` refreshes the usage report; `worker-cap.lua` hook fires | `settings.rs` tests, hooks tests, `usage_one_source.rs` |
| 18 | SETTINGS-FIELDS-1 | 5a | `ScopedRow` reuses `ConfigCard`'s field switch; the scope filter keeps only project/role/session fields | a checkbox field renders a switch and saves a boolean | config-card tests |
| 19 | SETTINGS-SCOPED-1 | 5d, 5e | the client scoped store is keyed by (key, target) and re-reads on `config_changed`; the daemon declares per-key scope | vitest; daemon test: project-scoped `usage.pacing` is either refused or used | settings store tests |
| 20 | NOTIFY-ONE-1 | 7 | `NotificationHub` reads its settings live (`NotificationSettings::of`) and a real clock; `infantry_notify` delegates to `notification_post`; `notify.quietHours` is the one key, with the other read as a fallback | quiet hours hold an agent notice | `infantry-mail` notify tests |
| 21 | ROLES-PUSH-1 | 8a | the MCP role tools publish like the frames; one `role_write(req, caller)` policy, with `tools` blocked for agents | MCP edit → UI receives `roles` | knowledge tests |
| 22 | ROLES-FACE-1 | 8b, 8c | Roles tab uses `RoleAvatar` and `DEFAULT_ROLE_COLOR`; `RoleIcon` calls `useRolesLoadedOnce()` | open-and-save keeps the colour | avatar tests |
| 23 | CREATE-ONE-1 | 9a, 9b | `Board::create(req, creator, notify)` validates the project and records the creator for all surfaces | UI-created ticket has a creator; unknown project refused over MCP | board tests, CLI ticket tests |
| 24 | PROJECT-RESOLVE-1 | 9c, 9d | one daemon `resolve_project(caller)`; the CLI uses the registered folder project like the bridge; `epicId` accepted on update | create from a registered folder lands in its project | CLI tests |
| 25 | MAIL-ACTOR-1 | 10 | `MailRouter::send_as` / `read_as`; the owner's MCP mail is sent as `owner`; reads by others do not clear unread | a third-party read leaves the recipient's unread | mail unit and HTTP tests |
| 26 | STATUS-ONE-1 | 11a-c | one status→tone map in the kit; busy = `isRunning`; one working count | vitest | agent store tests |
| 27 | CONFIRM-1 | 12b | kit `ConfirmDialog` on `AppDialog`, used by every delete that has none | vitest per tab | kit tests |
| 28 | PLUGIN-APPROVE-1 | 12a | optional-member switch and Remove go through `ApprovalDialog`/`UninstallDialog` | vitest | plugin-manager tests |
| 29 | TEXT-AGO-1 | 13a | one `ago()` returning "5m ago"; the other seven helpers removed | vitest on each call site | ui kit tests |
| 30 | TEXT-MISC-1 | 13b-e | `RefusalBanner` everywhere; labels from `useAgent`; one attention row; `Markdown` for agent text | vitest | as touched |
| 31 | SWAP-ALLOW-1 | 14 | `validate_executor` shared by `new_record` and `swap_session` | swap to a disallowed model refused | sessions tests |
| 32 | CACHE-ONE-1 | 15 | agents read ticket status from the board store; one harness store per runner that re-asks on `ready` | deleted ticket drops its "review" | board/agents store tests |
| 33 | CLI-SHARE-1 | 16 | the CLI calls exported board validators; one plugin-call client; the error mapper; `Dispatcher::move_relative` | CLI `--role ""` clears | CLI tests |
| 34 | PATHS-ONE-1 | 17 | `infantry_core::paths::default_state_dir(env)` used by all seven | Linux and Windows path unit tests | migrate tests |
| 35 | LOG-ONE-1 | 18 | runner crates use `ilog!` with a sink the binaries install | runner error reaches the log sink | runner tests |

Tickets 1-6 together are the a0647fe1 fix; a0647fe1 stays held for the owner, and these are its parts.
