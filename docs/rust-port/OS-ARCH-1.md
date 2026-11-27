<!-- SPDX-License-Identifier: Apache-2.0 -->
# OS-ARCH-1: the Armory as its own app, a package-source abstraction in BattalionOS, third-party marketplaces, and a BattalionOS SDK

Status: **design for owner review** (ticket 9df1456b, 2026-11-27). No code changed. Every claim cites `file:line`.
The BattalionOS citations are from the BattalionOS repo at `origin/battalion-os` `bf80d4c` (written `BOS:` below); the
others are from this repo at `e2b54abc3`; `apps:` is the `battalionOS-apps` catalog repo at `089f695`.

Hierarchy used throughout: **BattalionOS (OS) > apps > plugins**. An app runs on the OS. A plugin extends one app (today
only Infantry AI has plugins). An app is never called a plugin.

---

## 0. Overlap check (NO REDO rule)

- Done work that touches this area: ARMORY-1/2/3 (`3e5abdeb7`, `f2282128a`, `ade83f525`, the daemon-side app updater),
  BOS-8 (`d3def4e9c`), BOS-PUB-0 (`31b8deb0e`), ARMORY-UPDATE-1 (`1e49c0a1c`, the prerelease channel feed), LOCAL-REPO-1
  (`27f094714`, private local repos), and in BattalionOS the Armory engine (`BOS:crates/battalion-host/src/armory/`).
- None of them separates the Armory from the OS, defines a package-source API for apps, describes a marketplace trust
  model, or plans a BattalionOS SDK. This ticket is a design only, so it **builds on** that work and re-does none of it.
  Every follow-up in section 5 is new work or a named, owner-approved change to earlier work (marked **changes earlier
  work**).

---

## 1. Current state

### 1.1 Where the Armory is today: built into the OS, in three pieces

There are **two Armories**, plus a third source/verify path for plugins.

**(A) The BattalionOS Armory: an engine in the OS core plus a screen in the OS shell.** It is not a separate package.

| Part | Where | Evidence |
|---|---|---|
| Engine (catalog, package check, install, update, rollback, remove, recover, OS self-update) | crate `battalion-host`, module `armory` | `BOS:crates/battalion-host/src/armory/mod.rs:1-33` (modules incl. `osupdate`, `:28`) |
| Version | none of its own: the workspace version, `0.1.0` | `BOS:Cargo.toml:5-6`; `BOS:crates/battalion-host/Cargo.toml:3` |
| Manifest | none: it is not an app; it has no `app.json` | the OS row "is not an app" `BOS:crates/battalion-desktop/src/access.rs:47` |
| Settings | `os.json` → `"armory"` (sources, size caps, timeouts, `pagesOnly`) | `BOS:crates/battalion-host/src/armory/mod.rs:53-108` |
| Sources | a plain URL list `armory.sources`, first source wins on a duplicate id | `BOS:.../armory/mod.rs:57-58`; `BOS:docs/apps/armory.md:17-21` |
| Screen | `Armory.tsx` (319 lines) inside the shell's own UI package `@battalion/desktop-ui` 0.1.0 | `BOS:crates/battalion-desktop/ui/src/Armory.tsx:1-26`; `BOS:crates/battalion-desktop/ui/package.json:2-4` |
| Commands | `os_catalog`, `os_install_app`, `os_update_app`, `os_update_later`, `os_rollback_app`, `os_remove_app`: **main window only** | `BOS:docs/commands.md:45-53`; `BOS:crates/battalion-desktop/src/commands.rs:356-510` |
| Wiring | the desktop host owns one `Armory` | `BOS:crates/battalion-desktop/src/host.rs:7,17,39` |
| First run | the installer's `first-run.json` installs apps through the same engine | `BOS:crates/battalion-host/src/firstrun.rs:1-13`; `BOS:crates/battalion-desktop/src/host.rs:250-252` |

**(B) The Infantry AI daemon's own Armory (ARMORY-1/2/3).** It lives in the Infantry daemon, a separate updater with a
different format:

- `rust/crates/infantry-daemon/src/compose/armory.rs:1-45`: catalog `apps.json` v1 (default
  `battalionOS-apps/main/apps.json`, `:32`), channels by `{channel}` substitution (`:14`, setting `armory.channel`
  `:33-34`), its own install dir `armory-apps` (`:44`), frames `armory_updates/check/update/progress` (`:38-42`).
- It verifies a raw ed25519 key over a digest; the BattalionOS engine says outright that this format "is not accepted
  here" (`BOS:.../armory/mod.rs:18-19`).
- Composed in the daemon at `rust/crates/infantry-daemon/src/compose/mod.rs:837-854`; its UI is the Infantry plugins
  `Infantry_Desktop/ui/src/updates.ts:1-5` and `Infantry_Installer/ui/src/armory.ts:1-10`.
- The catalog repo carries **both formats**: `apps:apps.json` (v1, `kind: shell`) and `apps:catalog.json` (v2, schema 2).

**(C) Infantry plugin sources** (plugins, not apps): `rust/crates/infantry-daemon/src/compose/sources.rs:1-27`
(folder, git, catalog URL), `module.sha256` digests (`:404-416`), `module.sig.json` ed25519 and a trusted-signers list
`plugin-signers.json` (`:418-487`). That is the right layer: plugins belong to the app.

**Local repos (LOCAL-REPO-1)** already write the BattalionOS formats: `rust/crates/infantry-cli/src/localrepo.rs:3-17`
(catalog v2, feed v1, `.bosapp` signed with a per-device minisign key at `<home>/keys/local-repo.key`, `:53-70`). The
BattalionOS side has no "local" source kind: a local repo works only as a `file:` URL in `armory.sources`.

### 1.2 The OS services the Armory uses

From `BOS:crates/battalion-host/src/armory/mod.rs:43-51` and the modules it declares:

| Service | Where | Generic today? |
|---|---|---|
| Paths (`apps/<id>/`, `catalog/`, `staging/`, `current.json`, `armory.lock`) | `BOS:crates/battalion-host/src/paths.rs:56-135` | yes |
| Atomic JSON store | `BOS:crates/battalion-host/src/store.rs` | yes |
| Locks (one action per app) | `BOS:crates/battalion-host/src/lock.rs`; `mod.rs:21` | yes |
| Journal (crash recovery) | `BOS:crates/battalion-host/src/journal.rs`; `armory/recover.rs` | yes |
| Supervisor (stop / start / prepare an app for update) | `BOS:crates/battalion-host/src/supervisor.rs` | yes |
| Download with caps, sha256, minisign verify, unzip limits, pages-only check | `BOS:.../armory/package.rs:80,230,254` | yes |
| Catalog + feed formats | `BOS:crates/battalion-app-api/src/catalog.rs:9-217` (Apache-2.0) | yes |
| Progress events to every window (`os://armory-progress`) | `BOS:crates/battalion-desktop/src/events.rs:11-12` | yes (just named "armory") |
| Settings in `os.json` | `mod.rs:110-120` | yes |

So the engine is already almost pure mechanism. What is **not** abstraction: the screen being shell code, the
`os_*` package commands being main-window-only (no app can call them), the source list being a bare URL list with a
hard-coded first-wins policy, and the name "Armory" on an OS service.

### 1.3 The Kotlin SDK and who uses it

- It is the **Infantry AI plugin SDK**, not an OS SDK. Maven group `tech.superiorsoftllc.infantry` on Maven Central
  (`gradle/sdk-publish.gradle.kts:15`), seven artifacts (`:38-46`): `infantry-plugin-api`, `infantry-protocol`,
  `infantry-daemon-api`, `infantry-harness-api`, `infantry-ui-core`, `infantry-sdk-bom`, `infantry-sdk-catalog`, plus the
  Gradle plugin `tech.superiorsoftllc.infantry.plugin` (`templates/plugin-repo/README.md:11-14`).
- Source: `superiorSoftLibrary/infantryPlugins` (45 files: `ModuleManifest`, `Services`, `CapabilityWire`...),
  `infantryDaemonApi` (`DaemonApi.kt`, http, storage, plugin secrets, board, knowledge...), `infantryHarnessApi` (3
  files), `infantryProtocol` (45 files), `infantryUiCore` (505 files, Compose UI).
- Users today: only the Kotlin tree. 44 Gradle builds depend on it (`plugins/{official,examples,demo,_template}/*/daemon/
  build.gradle.kts`) and `templates/plugin-repo`. All of that is history on main (`AGENTS.md` section 8). The public
  `infantry-plugins` repo has no Gradle dependency on it (its plugins are `module.json` + WASM/UI). External users on Maven
  Central are unknown.

### 1.4 The Rust / TS SDK pieces that already exist

| Piece | Layer | Status | Evidence |
|---|---|---|---|
| `battalion-app-api` (manifest, catalog, feed, version, C ABI v1, JSON schemas) | **OS → app contract** | Apache-2.0, not published | `BOS:crates/battalion-app-api/src/lib.rs:1-20`; `abi.rs:1-33`; `schemas/*.json` |
| App permissions list | OS → app | 7 names | `BOS:crates/battalion-app-api/src/manifest.rs:167` |
| Page ↔ OS bridge (frame commands) | OS → app page | 13 commands, no package commands | `BOS:crates/battalion-desktop/ui/src/frames.ts:1-10` |
| UI kit (`kit/components`, `blocks`, `theme.css`) | OS shell | inside the shell package, not exported | `BOS:crates/battalion-desktop/ui/kit/` |
| `infantry-plugin-sdk` + `infantry-plugin-wit` (WIT world `infantry:plugin@0.1.0`: log, config, settings, storage, events, http, frames) | Infantry app → plugin | `publish = false` | `rust/crates/infantry-plugin-sdk/Cargo.toml:9`; `rust/crates/infantry-plugin-wit/wit/daemon-plugin.wit:19-166` |
| `@infantry/ui-plugin-api` (slots, daemon link, lent React + kit, build helper) | Infantry app → plugin | `private: true` | `app/packages/ui-plugin-api/package.json:2-4` |
| Packaging + signing | tooling | Python `scripts/bos-package.py` (`:1-30`) and Rust `infantry-cli` `localrepo.rs` — two implementations | as cited |

---

## 2. Target layers

```text
┌───────────────────────────────────────────────────────────────────────────────┐
│ Plugins       extend one app (Infantry AI plugins: WIT + ui-plugin-api)       │
├───────────────────────────────────────────────────────────────────────────────┤
│ Apps          Infantry AI · the Armory (default marketplace) · Acme Market …  │
│               each: app.json, own version + channels, own updates             │
├───────────────────────────────────────────────────────────────────────────────┤
│ BattalionOS   abstractions only: lifecycle · windows · storage · permissions  │
│  (MPL-2.0)    · notifications · PACKAGES (sources, list, verify, install,     │
│               update, rollback, remove) · consent dialogs · OS self-update    │
│               + a minimal recovery list (no store, no browsing)               │
└───────────────────────────────────────────────────────────────────────────────┘
```

### 2.1 OS core: abstractions only

Unchanged and already generic: app lifecycle (supervisor), windows (`os_open_app_window` …), storage (`data_dir`), the
permission check (`manifest.rs:167` + `access.rs`), notifications (`os_notify`). New:

**The package service** (the engine of section 1.2, renamed from `armory` to `packages`; the behaviour stays).

Contract (Rust trait inside the OS; the same operations exposed to apps as frame commands):

```rust
/// A place packages come from. The OS ships three kinds; it names no source.
pub enum SourceKind { Catalog /* https: or file: catalog v2 */, Local /* <home>/local-repos/<slug> */, }
pub struct SourceRecord {
    pub id: String,                 // stable, made by the OS
    pub kind: SourceKind,
    pub location: String,           // url or folder
    pub owner: Owner,               // System | User | App(app_id): who registered it
    pub label: String,              // shown in consent and lists
    pub enabled: bool,
}
pub trait Packages {
    fn sources(&self) -> Vec<SourceRecord>;
    fn add_source(&self, req: AddSource, by: Owner) -> Result<SourceRecord, Refusal>;   // consent first (2.3)
    fn remove_source(&self, id: &str, by: Owner) -> Result<(), Refusal>;               // only its owner or the user
    fn list(&self, source: Option<&str>) -> Listing;           // apps, versions per channel, compatible, rejected, fromCache
    fn versions(&self, app: &str, source: &str) -> Vec<ChannelVersion>; // {channel, version, notes}
    fn install(&self, app: &str, source: &str, channel: &str) -> JobId;  // consent first: shows app.json permissions
    fn update(&self, app: &str) -> JobId;                      // from the PINNED source + key + channel only
    fn set_channel(&self, app: &str, channel: &str) -> Result<(), Refusal>;
    fn rollback(&self, app: &str) -> JobId;
    fn remove(&self, app: &str, keep_state: bool) -> JobId;
    fn installed(&self) -> Vec<InstalledApp>;
}
```

- **Channels are data.** A catalog entry maps channel name → feed (`BOS:docs/apps/armory.md:43,59`). The OS knows only
  that `stable` is the default (`BOS:docs/apps/armory.md:59`). Conventional names (documented, not enforced):
  `stable`, `prerelease`, `nightly`.
- **Verify** stays exactly today's order (`BOS:docs/apps/package-and-sign.md:66-78`): plan → download + size + sha256 →
  minisign with the pinned key → unpack limits → manifest → pages-only.
- **Install / update / rollback** stay journaled (`BOS:docs/apps/armory.md:9-15`).
- **New pin:** `current.json` already pins key and channel (`BOS:docs/apps/armory.md:79`); it also pins the **source
  id**. An update comes only from that source. A second source offering the same id is shown as "also offered by …",
  never used silently. This replaces the global first-wins rule (`mod.rs:57`) for installed apps and stops a
  marketplace from taking over another source's app.
- **Recovery list.** The shell keeps a small OS list of installed apps with Remove, Roll back and Repair (reinstall the
  pinned version). No browsing and no catalog UI. It exists so a broken Armory can never stop the person from fixing or
  removing apps (2.2).
- **OS self-update** (`os_update_*`, `BOS:docs/commands.md:199-209`) stays an OS service. It is not a package from a
  source: its key is in the OS build.

**Options considered for how apps reach the package service:**

| Option | For | Against | Decision |
|---|---|---|---|
| (a) More frame commands on the existing page bridge (`frames.ts`), gated by new permissions | No new channel; identity is already proven by the bridge (`frames.ts:5-7`); works on desktop and phone | A page-less app cannot manage packages | **Chosen**: a marketplace is a UI anyway |
| (b) ABI v2: a call table handed to the app library | Native apps can call it | New frozen ABI, Android pages-only cannot use it (`mod.rs:79-81`) | Later, only if a headless marketplace is needed |
| (c) A loopback HTTP API | Language-neutral | A new port, a new auth token, a new attack surface | Rejected |

### 2.2 The Armory: an app

- `app.json` id `armory`, **page-only** (no library, no `init`), so the same package runs on Windows and Android
  (`BOS:docs/apps/armory.md:68-72`).
- Permissions: `packages.read`, `packages.manage`, `packages.sources`, `network` (icons).
- Its own catalog entry with its own key and channels (`stable`, `prerelease`) in `battalionOS-apps`. It updates like
  any app, through the package service, without an OS release.
- The UI is today's `Armory.tsx`, moved and pointed at the frame commands instead of `os_catalog`/`os_install_app`.
- **Bootstrapping.** The OS installer bundles the Armory package and the first-run plan always lists it
  (`firstrun.rs:12` plan format). It shows as "Comes with BattalionOS". It can be updated and rolled back. It cannot be
  removed from the Armory itself; it can be removed from the recovery list, and Repair reinstalls the bundled copy.
- **The default marketplace** = the Armory registers the `battalionOS-apps` catalog as a source with owner `System`
  (seeded by the installer, as `firstrun.rs` already seeds sources), so it shows even if the Armory app is broken.

**Options considered for bootstrapping:**

| Option | Against | Decision |
|---|---|---|
| (a) Bundled package, installed at first run, updatable on its own, plus the OS recovery list | One more package in the installer | **Chosen** |
| (b) Keep it compiled into the shell but versioned separately | It is still not its own app; it needs an OS release to change | Rejected |
| (c) Not bundled; download on first open | Offline first run has no way to install anything | Rejected |

### 2.3 Third-party marketplaces and the trust model

A marketplace is an app (for example `acme-market`) that holds `packages.sources` and registers its catalogs.

| Question | Rule |
|---|---|
| Who may register a source | An app with `packages.sources` in its `app.json` (enforced like the other permissions, `manifest.rs:270`), or the person in OS settings. |
| Consent | The **OS** shows the dialog, never the app: "Acme Market wants to add the source *Acme Apps* (`https://…`). Apps from it are checked with each app's own key. Allow / Don't allow". Remembered per (app, source location). |
| Ownership | A source records its owner (`App(acme-market)`). Only the owner or the person can remove it. Removing the marketplace app disables its sources and asks whether to remove them; installed apps keep running and keep their pin. |
| Keys | Unchanged: each catalog entry carries the author's minisign key; the first install pins it; updates check the pinned key, never a newer catalog key (`mod.rs:13-17`). A source has no key of its own. A key change is a reinstall the person confirms. |
| Install consent | Every install from any source shows the app's `app.json` permissions in an OS dialog. The person confirms. The Armory gets no exemption. |
| Who may install | `packages.manage` can start install, update, rollback and remove, always through the OS dialogs. `packages.read` only lists. |
| Id collisions | Same id from two sources: the installed app follows its pinned source (2.1). A fresh install lets the person pick the source. |
| Insecure URLs | As today: `https:` or `file:` only; loopback `http:` behind the developer setting (`mod.rs:82-84`). |
| Private local repos (owner note 11-27) | A first-class `Local` source kind: the OS discovers `<home>/local-repos/*/repo.json` (the LOCAL-REPO-1 layout, `localrepo.rs:8-17`). Packages are signed with the **device key** (`localrepo.rs:53-70`); the trust is "made on this device". Shown with a *Local* badge. Never synced off the device. This is how agents create and install apps on the fly. |

**Options considered:** a central allow-list of approved marketplaces (rejected: it goes against "developers are free to
install their own marketplaces"); no consent dialog (rejected: any app could add a source in the background); per-source
signing keys (rejected for now: keys per app already cover tampering; a source key can be added later without
breaking anyone, since it only adds a check).

### 2.4 What happens to the Infantry daemon's own Armory (1.1 B)

Under BattalionOS, Infantry AI is an app; an app should not be a second updater of apps and of the OS shell. Target:
Infantry AI shows its own update state by reading the package service (`packages.read`), and the daemon-side Armory is
kept only for a standalone install without BattalionOS. That **changes earlier work** (ARMORY-1/2/3), so it is a
separate follow-up that needs the owner's go (ticket 14). The plugin sources (1.1 C) stay in Infantry AI: plugins belong
to the app.

---

## 3. The BattalionOS SDK

### 3.1 What it is for and what it holds

For anyone building an **app** or a **marketplace** on BattalionOS. Not for Infantry AI plugins (those keep the Infantry
plugin SDK, an app's own SDK; see 3.3).

| Part | Holds | Source today |
|---|---|---|
| Manifest format | `app.json` types + JSON schema + validation | `battalion-app-api` `manifest.rs`, `schemas/app.schema.json` |
| Package / feed / catalog formats | `.bosapp` layout, feed v1, catalog v2 | `catalog.rs`, `schemas/{feed,catalog}.schema.json`; `package-and-sign.md:7-64` |
| Verification | the exact check the OS runs (one implementation, used by the OS and the tools) | moved out of `battalion-host/src/armory/package.rs:80` |
| Signing tools | keygen, sign, verify, feed build, catalog entry | `scripts/bos-package.py`, `scripts/bos-feed.py`, `infantry-cli/src/localrepo.rs` (three copies) |
| App runtime helpers | `battalion_app!` macro for the C ABI, ready file, health, prepare | `abi.rs`, `runtime.rs` |
| Page bridge client | typed `os_*` frame calls, permission errors | `frames.ts` (shell side only today) |
| Package API client | sources, list, versions, install… (2.1) for marketplaces | new |
| Local dev loop | `bos new`, `bos dev` (run an app folder in a dev OS, reload on build), `bos pack`, `bos sign`, `bos publish --repo` (local repo), `bos serve` (a loopback catalog for a test OS) | dev mode exists: `BOS:crates/battalion-host/src/dev.rs`, `BOS:docs/commands.md:215` |

### 3.2 Language bindings, and which comes first

1. **Rust first: crate `battalion-sdk`** (Apache-2.0), = `battalion-app-api` + the shared verify/sign library, and a
   `bos` binary for the tools. Why first: the contract, the verifier and both packers are Rust already; verification
   must be byte-for-byte the OS's, so it must be the same code; one Rust `bos` replaces three packers.
2. **TS second: npm `@battalion/app-sdk`**: the page bridge client, the package API client, and the types generated from
   the JSON schemas in `battalion-app-api/schemas` (so TS never drifts from Rust). No signing in TS: pages call `bos`.

Trade-off recorded: TS first would serve page-only app authors sooner, but would need a second verifier or a WASM build
of the Rust one; the schema-generated types give TS authors most of the value from day one of step 2.

### 3.3 Migration off the Kotlin SDK

The Kotlin SDK splits along the hierarchy: what is about **apps** goes to the BattalionOS SDK; what is about **Infantry
plugins** goes to the Infantry plugin SDK, which is published and builds on `battalion-sdk` for signing.

| Kotlin artifact | Goes to | Mapping |
|---|---|---|
| `infantry-plugin-api` (`ModuleManifest`, `Services`, `CapabilityWire`…) | Infantry plugin SDK: `module.json` schema + `infantry-plugin-sdk` | manifest **one to one**; JVM loading (`PluginManagerPort`, classloaders) **dropped** |
| `infantry-daemon-api` (`DaemonApi`: http, storage, secrets, board, knowledge…) | WIT imports (`daemon-plugin.wit:103-166`) | http, storage, settings, events, log **one to one**; board / agents / knowledge become generic `frames` calls; in-process Kotlin interfaces **dropped** |
| `infantry-protocol` | `infantry-protocol` crate + TS types in `@infantry/client` | **one to one** (the wire is the contract) |
| `infantry-harness-api` | `infantry-harness` crate | stays a compiled-in Rust trait; not a plugin SDK part yet |
| `infantry-ui-core` (Compose, 505 files) | `@infantry/ui-plugin-api` (React) | **rewrite**, not a mapping; the slots map one to one |
| `infantry-sdk-bom`, `infantry-sdk-catalog`, Gradle plugin | Cargo / npm versions + `bos` and `infantry plugin` CLIs | **dropped** |
| Signing / packaging in the Gradle plugin | `battalion-sdk` (`bos pack`, `bos sign`) | moves to the OS SDK: one signer for apps and plugins |

Order: (1) publish `battalion-sdk`; (2) publish the Infantry plugin SDK crate and `@infantry/ui-plugin-api` (drop
`publish = false` / `private`); (3) a Rust/TS plugin template repo replaces `templates/plugin-repo`; (4) the Kotlin
artifacts get a last release with a deprecation notice pointing at the new ones; no new Kotlin releases after that. The
Kotlin tree itself stays on `legacy-java` as today.

---

## 4. Decisions that are expensive to reverse

1. **The package API names and permission names** (`packages.read/manage/sources`, the frame command names). Apps and
   marketplaces compile against them, and the commands doc is frozen v1 (`BOS:docs/commands.md:1`). Renaming later
   breaks every marketplace. Get them right in ticket 4.
2. **Pinning source + key per installed app.** Loosening a pin later is easy; tightening it after people have installed
   from several sources strands those installs.
3. **The Armory as a removable app with an OS recovery list.** Without the recovery list, a broken Armory update would
   leave no way to update or remove anything. Adding the list later means a user already stuck stays stuck.
4. **minisign as the one signature scheme** for apps (already the OS rule, `mod.rs:13-19`). The daemon-side ed25519
   format must not spread further.
5. **Public crate and npm names** (`battalion-sdk`, `@battalion/app-sdk`, `bos`). Registry names cannot be taken back.
6. **Consent is OS-owned.** If apps ever show their own consent, every later security fix needs every app to change.

---

## 5. Follow-up tickets (listed, not filed)

Each one is small and ships alone. BOS = BattalionOS repo, IAI = this repo, CAT = `battalionOS-apps`.

| # | Id | Repo | What | Depends on |
|---|---|---|---|---|
| 1 | CHAN-1 | CAT | Fold in ARMORY-UPDATE-1: the CI moves a `bos-prerelease` feed (`.github/workflows/os-app-release.yml:14-15,143-154`) but `catalog.json` lists only `stable` and `nightly` (`apps:catalog.json:15-17`). Add `"prerelease": …/bos-prerelease/feed.json`. Data only. | none |
| 2 | OS-PKG-0 | BOS | Rename the engine module `armory` → `packages`; source records (`id, kind, location, owner, label, enabled`) in `os.json`, still reading `armory.sources`. No behaviour change. | none |
| 3 | OS-PKG-1 | BOS | `Local` source kind: discover `<home>/local-repos/*` (LOCAL-REPO-1 layout), *Local* badge, device-key trust. | 2 |
| 4 | OS-PKG-2 | BOS | Pin the source id in `current.json`; updates only from the pinned source; "also offered by" on collisions. | 2 |
| 5 | OS-PKG-3 | BOS | Permissions `packages.read`, `packages.manage`, `packages.sources` (`manifest.rs:167`) and the package frame commands on the page bridge (`frames.ts:10`), plus the commands doc. | 2 |
| 6 | OS-PKG-4 | BOS | OS consent dialogs: add a source, install permissions. | 5 |
| 7 | OS-CHAN-1 | BOS | Per-app channel switch (`set_channel`), with a version list per channel in the listing. | 2 |
| 8 | SDK-RS-1 | BOS | `battalion-sdk` crate: `battalion-app-api` + verify/sign library moved out of `package.rs`; the OS uses it. | none |
| 9 | SDK-CLI-1 | BOS | `bos` CLI: `new`, `pack`, `sign`, `feed`, `publish --repo`, `serve`, `dev`. | 8 |
| 10 | SDK-CLI-2 | IAI | `scripts/bos-package.py` and `infantry app publish` call `bos` instead of their own packers (**changes earlier work**: BOS-9, LOCAL-REPO-1; same outputs). | 9 |
| 11 | ARMORY-APP-1 | BOS | The Armory as a page-only app (`armory`), built from `Armory.tsx` on the package frame commands; its own catalog entry and channels. Runs beside the built-in screen. | 5, 6 |
| 12 | ARMORY-APP-2 | BOS | The installer bundles the Armory; the shell keeps only the recovery list; the built-in Armory screen is removed (**changes earlier work**; owner go). | 11 |
| 13 | SDK-TS-1 | BOS | `@battalion/app-sdk`: bridge + package API clients, types generated from the schemas. | 5, 8 |
| 14 | DAEMON-ARMORY-1 | IAI | Owner decision: under BattalionOS the Infantry daemon stops being an app updater and reads `packages.read` instead; the ARMORY-1 path stays only for standalone installs (**changes earlier work**). | 5 |
| 15 | MKT-SAMPLE-1 | BOS | A sample third-party marketplace app in `fixtures/` that registers a source through the API: the proof that the API is enough (the showcase-plugin rule). | 6, 13 |
| 16 | SDK-PLUGIN-PUB-1 | IAI | Publish `infantry-plugin-sdk` and `@infantry/ui-plugin-api`; a Rust/TS plugin template repo. | 8 |
| 17 | SDK-KT-EOL-1 | IAI | Last Kotlin SDK release with a deprecation notice pointing at 13 and 16. | 16 |

Suggested order: 1 (now, data only) → 2 → 8 → 4, 5 → 6 → 3, 7 → 11 → 9, 13 → 15 → 12 → 10, 14, 16, 17.

---

## 6. Not checked / test later

- I read BattalionOS at the last fetched `origin/battalion-os`; I did not fetch, so commits newer than `bf80d4c` are
  not covered.
- Who consumes the Kotlin artifacts on Maven Central outside this repo is unknown (no download stats were read).
- Nothing was run: this is a design only.
