<!-- SPDX-License-Identifier: Apache-2.0 -->
# DEV-CHANNEL plan: a CI-built, CI-signed "dev" update channel

Ticket DEV-CHANNEL-0 (4d842929), 2026-11-28. **Plan only.** No workflow, feed, tag or release was changed for it.

Owner, 2026-11-28: "so we have channels. why cant we make a local channel? so there is no need to do a ship it, you just
have it ready".

**Why not a local channel.** Every update is signature-checked against a pinned key. The keys are BattalionOS
`6F8ADF0B3874237E` (`BOS_UPDATER_PRIVATE_KEY`) and Infantry `TAURI_SIGNING_PRIVATE_KEY`. Both exist only as CI
secrets, so a build made on the PC cannot feed the updater. The "local" channel is therefore a **CI dev channel**: every
green push to `battalion-os` builds, signs and publishes on its own, and the owner's installed app picks it up. Nobody has
to say "ship it".

Facts below were read from the code on 2026-11-28: infantry-ai `origin/battalion-os` 3788e2a67 and BattalionOS
`origin/main` = `origin/battalion-os` b80f41d. The code wins where this page and it disagree.

## 0. What exists today

| Piece | Repo | What it does now |
|---|---|---|
| `os-desktop-release.yml` | BattalionOS | Tag `bos-v<x.y.z>` runs `packaging/release-os.ps1`: MSI, minisign `.sig`, `latest.json`, release `v<x.y.z>` **marked latest**. The version must match `^\d+\.\d+\.\d+$`. |
| OS feed | BattalionOS | `crates/battalion-desktop/tauri.conf.json` `plugins.updater.endpoints[0]` = `releases/latest/download/latest.json`. The pubkey is minisign `6F8ADF0B3874237E`. `osupdate.rs` reads that one URL, and it is compiled in. Only a `test-update` cargo build honours `BATTALION_OS_UPDATE_FEED` / `_PUBKEY`. **The OS has no channel today**: one feed, which is GitHub's "latest". |
| `android-release.yml` | BattalionOS | Tag `bos-android-v<x.y.z>` builds a prerelease APK and writes `bos-android.json` on `bos-android-stable`. `versionCode = major*10000+minor*100+patch`, and a `-suffix` is refused. The phone reads `crates/battalion-android/os-feed.json` (compiled in). |
| Version order | BattalionOS | `battalion-app-api/src/version.rs`: `x.y.z[-pre]`, and a pre sorts before its release. **Two pres compare as plain strings** (`a.cmp(b)`), so `dev.10 < dev.9`. |
| Armory channels | BattalionOS | A catalog entry has `channels: {name: feedUrl}` (schema 2). `os_set_app_channel` (ARMORY-CHANNEL-SWITCH, 2e4e2a2) saves an app's channel and reads that feed. An update still refuses a version that is not newer, so it never silently downgrades. `os_rollback_app` goes back to the `previous` slot. |
| `os-app-release.yml` | infantry-ai | Tag `os-app-v<v>` packs and signs the `.bosapp` (windows-x86_64 and the page-only android-aarch64). It makes release `os-app-v<v>` (**prerelease, never latest**) and moves `bos-prerelease/feed.json` through `scripts/bos-feed.py`. `bos-stable` is moved by hand. `bos-nightly` is reserved. |
| `scripts/bos-feed.py` | infantry-ai | Rebuilds a channel feed from a release's assets. It refuses unless sha256, size, signature and URL agree, and it verifies the signature against the key. The URL is pinned to `releases/download/os-app-v{version}/`. |
| `android-release.yml` | infantry-ai | Tag `android-v<v>` makes the standalone APK and moves `android.json` on `android-stable`. |
| Standalone app | infantry-ai | `rust-release.yml` + `rust-promote.yml`. The updater reads this repo's **GitHub "latest" release** (now `rust-v0.7.2`). Anything marked latest in infantry-ai reaches every standalone install. |
| Calendar | infantry-ai | `plugins/official/Infantry_Calendar` exists only on `feature-calendar` (owner rule 2026-11-16: own branch, no nightly). It is not in `battalion-os`. |
| CI tests | both | infantry-ai `rust-tests.yml` runs on push to `battalion-os` (paths `rust/**`; 2 windows jobs, about 25 min). **BattalionOS has no test workflow**: it has only the two release workflows. |

## 1. Push → green → signed dev build → dev feed

### Trigger: a reusable workflow called from the test workflow

| Option | Trade-off |
|---|---|
| `workflow_run` on "tests completed" | It runs only when the workflow file is on the **default branch** (`main`), and dev work lands on `battalion-os`. It would need a stub on `main`. Rejected. |
| A tag pushed by CI | A tag pushed with `GITHUB_TOKEN` starts no workflow, so a PAT would have to be stored. More secrets, more risk. Rejected. |
| **`needs:` job in the test workflow that `uses: ./.github/workflows/<x>-dev.yml`** (chosen) | The reusable file comes from the same commit, and it runs only after the test jobs pass, which is exactly "after CI green". `secrets: inherit` passes the signing secrets. The cost is that a test-workflow edit can affect dev. |

In each repo:

* infantry-ai: `rust-tests.yml` gets a last job `dev` with `needs: [<test jobs>]` and
  `if: github.event_name == 'push' && github.ref == 'refs/heads/battalion-os'`. It calls the new `os-app-dev.yml`.
  `rust-tests.yml` has a `paths` filter, so a push of only `app/**` would skip both tests and dev. Ticket 2 widens that
  filter to `app/**`, which also makes those pushes tested.
* BattalionOS: a new `tests.yml` (`cargo test --workspace`, Windows) on push to `battalion-os` and `main`. Its last job
  calls `os-desktop-dev.yml`. Until it exists, "green" means nothing for BattalionOS. This is a precondition, not an option.

The dev workflows have `concurrency: { group: <repo>-dev, cancel-in-progress: true }`. Only the newest push builds, and a
burst of 5 merges costs one build.

### Version and naming

The updater accepts only a version **newer** than the installed one. That rules out a version equal to the last stable, and
three comparers must agree on the order: BattalionOS `version.rs` (string compare on the pre), Rust/Tauri `semver`
(numeric identifiers, no leading zeros), and Tauri's MSI bundler (pre must be numeric only and ≤ 65535).

**Rule (both apps):** `X.Y.Z-NNNNN`.

* `X.Y.Z` = the last **stable** version's patch + 1. For BattalionOS that is the last `bos-v*` tag; for Infantry it is the
  version the `bos-stable` feed holds. Example: stable 0.2.4 → dev `0.2.5-10001`.
* `NNNNN` = `10000 + github.run_number` of the dev workflow. It is always 5 digits with no leading zero, so the string
  compare and the numeric compare agree, semver accepts it, and the MSI accepts it (≤ 65535). That allows 55,535 builds.
  The workflow fails loudly at the cap.
* Order: `0.2.4 < 0.2.5-10001 < 0.2.5-10002 < 0.2.5`. A dev build always sits **between** the last stable and the next
  stable, so the next stable is a normal update for a dev user.
* A guard step refuses to publish a version not greater than what the dev feed holds. It is the same "never roll the feed
  back" rule `rust-promote.yml` uses. This also covers `run_number` resetting if the workflow file is renamed.

Rejected: `-dev.N`, because `version.rs` sorts `dev.10` before `dev.9` and MSI refuses an alphanumeric pre. A timestamp
pre was also rejected, because MSI refuses anything over 65535. Pre-padding with zeros was rejected because semver forbids
leading zeros.

| | BattalionOS (OS desktop) | Infantry AI (.bosapp) |
|---|---|---|
| Release / tag | `bos-dev-v0.2.5-10001`, **`--prerelease --latest=false`**, made by `gh release create --target $GITHUB_SHA` (no git push) | `os-app-v0.8.17-10001`, `--prerelease --latest=false` (the name `bos-feed.py` already expects) |
| Assets | MSI, `.sig`, `latest.json` | the two `.bosapp` files, `.sig`, `feed.json`, `catalog-entry.json`, `public.key` (same as `os-app-release`) |
| Dev feed | rolling prerelease **`os-dev`** holding `latest.json` | rolling prerelease **`bos-dev`** holding `feed.json` (`bos-nightly` stays reserved for scheduled builds) |
| Signed by | `BOS_UPDATER_PRIVATE_KEY` (6F8ADF0B3874237E), same as stable | `TAURI_SIGNING_PRIVATE_KEY`, same as stable |
| Notes | `dev build <short sha>: <first line of the head commit>` | same |

**One key, not a separate dev key.** A dev key would isolate the channels cryptographically. But the catalog pins one
`publicKey` per app (not per channel) and the OS pins one pubkey per build, so it would need a schema change on both sides
plus two keys to guard. Rejected. Isolation comes from **which feed the workflow may write**, and a workflow-text test
enforces that (section 3).

The existing tag workflows must not pick up a dev tag:

* `os-app-release.yml`: change `tags: ['os-app-v*']` to `['os-app-v*', '!os-app-v*-*']`.
* `os-desktop-release.yml`: its trigger is `bos-v*`. The dev prefix `bos-dev-v` does not match that glob, and dev tags are
  made through the API (which starts no workflow). It stays unedited.
* `rust-promote.yml` acts only on `rust-v*`, so it is untouched.

### Pruning

The last dev workflow step deletes dev releases older than the newest **K**, with `gh release delete <tag> --cleanup-tag`.
K comes from the workflow input/env `DEV_KEEP`, default 5. It never deletes:

* a tag not matching `^os-app-v\d+\.\d+\.\d+-\d{5}$` (Infantry) or `^bos-dev-v\d+\.\d+\.\d+-\d{5}$` (BattalionOS);
* the release the dev feed currently names;
* the rolling `bos-dev` / `os-dev`.

An installed app's rollback slot (`previous`) is local, so pruning never breaks rollback.

## 2. How an installed app picks a channel

**Infantry AI, and any app in the Armory.** The mechanism exists. `os_set_app_channel` plus the channel picker
(ARMORY-CHANNEL-SWITCH) list every channel the app's catalog entry names. Adding a channel is **data**: the Infantry entry
in the `battalionOS-apps` catalog gains `"dev": ".../releases/download/bos-dev/feed.json"` next to `stable` and
`prerelease`. No app code changes. That catalog repo is outward-facing, so the edit needs the owner's approval.

**BattalionOS itself.** There is no OS channel today: one URL, compiled in. Plan:

* `tauri.conf.json` keeps `endpoints[0]` as the stable feed, so the Tauri plugin and older builds are unaffected.
* A new data file, `crates/battalion-desktop/os-channels.json`, is compiled in like `os-feed.json`:
  `{"stable": ".../releases/latest/download/latest.json", "dev": ".../releases/download/os-dev/latest.json"}`.
  Both feeds use the same pinned pubkey. No env var or setting can name a URL. A setting only picks a **key** of that
  map, so the "no door to another feed" rule of `osupdate.rs` holds.
* Armory → BattalionOS row → **Update channel: Stable / Dev**. It is saved in the host's settings, the default is
  `stable`, and it is switched off by choosing Stable.
* **On dev, the check reads both feeds and offers the higher version.** Without this, a dev user would never see a stable
  that ships between two dev builds. The OS check gains this rule, and the Armory gains the same rule for apps: on a
  channel other than stable, also read stable. It is a mechanism with no preference in it.

**Android (both apps): not in the first cut.** BattalionOS's `versionCode = major*10000+minor*100+patch` leaves no
integer between 0.2.4 (204) and 0.2.5 (205) for dev builds. The standalone Infantry APK belongs to the standalone line,
which stays unchanged. The Infantry phone **page** package is a `.bosapp` and rides the `bos-dev` feed with no APK change.
A later ticket (ticket 5) can move BattalionOS Android to `versionCode = (major*10000+minor*100+patch)*1000 + n`:
stable = `…999`, dev = `…000+n`. It is a one-time increase, so installed phones still update, but it is a scheme change
that is expensive to reverse.

## 3. Safety

| Rule | How it holds |
|---|---|
| **Stable is never touched by dev** | Dev workflows upload only to their own tag and to `bos-dev` / `os-dev`. A workflow-text test (same style as the one pinning `os-app-release.yml`) fails if a dev workflow names `--latest` without `=false`, `latest.json` in infantry-ai, `bos-stable`, `bos-prerelease`, `rust-stable`, `android-stable`, `bos-android-stable`, or `gh release edit`. After `gh release create`, a step asserts `gh release view --json isLatest` is false. This matters most in BattalionOS, where "latest" **is** the stable OS feed. |
| **Rollback dev → stable** | (a) Switch the channel to Stable. The next stable `X.Y.Z` is newer than every `X.Y.Z-NNNNN`, so the app moves back on the next stable with no downgrade. (b) Right away: `os_rollback_app` returns an app to its previous version (exists). (c) For the OS: install the stable MSI by hand. Whether the Tauri MSI template allows a downgrade is unverified, so ticket 1 checks it on a throwaway VM. No automatic downgrade path is planned: it would risk a newer state schema read by older code, and the Armory refuses it on purpose. |
| **Calendar stays out** | Dev runs only on `refs/heads/battalion-os`, where `Infantry_Calendar` does not exist. A check step after "Stage the plugins" fails if any staged module name is in `DEV_EXCLUDED_PLUGINS` (env, default `Infantry_Calendar`). That covers the case where it ever reaches the branch by mistake. The same check is added to `os-app-release.yml` only if the owner asks. |
| **rust-v0.7.2 and the standalone feed unchanged** | Dev releases are `--latest=false` prereleases whose tags never start with `rust-v`. `rust-release.yml`, `rust-promote.yml`, `android-release.yml` (infantry-ai) and `android.json` are not edited. |
| **Never auto-promoted** | No dev workflow can write a stable feed (the text test above). Promotion stays the existing by-hand path: a `bos-v*` / `os-app-v*` stable tag, then moving `bos-stable`. A dev build is never re-labelled as stable: stable is always rebuilt from its own tag. |
| **Secrets** | Same CI secrets, read only inside the signing step, written to `RUNNER_TEMP` and deleted (as `os-desktop-release.yml` does). No throwaway key on a dev run: a missing secret fails the run. |

### CI cost per push

These are estimates from today's timeouts and job shapes. Ticket 1 measures them.

| Job | Runner | Wall time | Billed minutes if the repo is private (Windows = 2×) |
|---|---|---|---|
| infantry-ai tests (exists) | 2 × windows | about 25 min | already spent |
| infantry-ai `os-app-dev` | windows-2022 + ubuntu | about 30–40 min | about 60–80 + 2 |
| BattalionOS `tests` (new) | windows | about 15–20 min | about 30–40 |
| BattalionOS `os-desktop-dev` | windows | about 20–30 min | about 40–60 |

About 100–140 extra billed minutes for a push that triggers both. Public repos are free. Cost controls (each one a
workflow input/env with the cheaper default):

* `cancel-in-progress` collapses bursts.
* The `paths` filters skip docs-only pushes.
* `DEV_MAX_PER_DAY` (default 6) skips a build once the day's count is reached; the next push builds.
* `Swatinem/rust-cache` is already in place.

## 4. Updater risks and the throwaway-feed test

| Risk | Mitigation |
|---|---|
| Version order disagrees between `version.rs`, `semver` and MSI | The fixed-width 5-digit numeric pre (section 1). Unit tests in `version.rs` cover `0.2.4 < 0.2.5-10001 < 0.2.5-10002 < 0.2.5` and `0.2.5-10009 < 0.2.5-10010`. A workflow check refuses any other shape. |
| A dev build marked latest reaches every stable OS | `--latest=false`, plus the `isLatest` assertion, plus the text test. |
| Signature: a dev package signed wrong blocks updates | `bos-feed.py --pubkey` (exists) and a minisign verify of the MSI `.sig` against the tauri.conf pubkey **before** any upload. A failed verify publishes nothing. |
| Downgrade: a user on dev whose next stable is older than the installed dev | Impossible by the version rule (dev = next patch's pre). For an emergency, rollback (a)/(b) in section 3. |
| A dev feed 404s or holds junk | Exists: a missing or broken feed is "no offer", not an error (`os_set_app_channel`, `check_os_update`). |
| `run_number` resets | The never-backwards guard against the dev feed. |
| MSI refuses `X.Y.Z-NNNNN` or upgrade detection ignores the 4th field | Ticket 1 proves `0.2.5-10001` → `0.2.5-10002` → `0.2.5` upgrades on a clean VM. If MSI cannot do it, dev uses the NSIS bundle (Tauri updater supports it), and that ticket says so. |

**Test on a throwaway feed first (ticket 1, before any real feed):**

1. Run the dev workflows by hand (`workflow_dispatch`) with `channel_release: dev-test` and `prune: false`. They write only
   to a scratch prerelease `os-dev-test` / `bos-dev-test`, which is in no catalog and no build.
2. BattalionOS: a `test-update` build, with `BATTALION_OS_UPDATE_FEED` set to the scratch `latest.json`, installed on a
   throwaway VM. Walk stable 0.2.4 → `0.2.5-10001` → `0.2.5-10002`, then a stable-shaped `0.2.5` on the same scratch
   feed. Check that a `0.2.5-10001` feed offers nothing to `0.2.5-10002`.
3. Infantry: a local catalog (LOCAL-REPO-1; `file:`/loopback URLs are allowed) with a `dev` channel pointing at the
   scratch feed. Run `os_set_app_channel` dev → update → `os_rollback_app` → channel stable.
4. Delete the scratch releases. Only then does ticket 3 point at `bos-dev` / `os-dev`.

## 5. Implementation tickets (in order)

1. **DEV-CHANNEL-1 (BattalionOS): test gate and dev workflow, scratch feed only.** Add `tests.yml` with the `dev` job,
   and `os-desktop-dev.yml`: version rule, sign, verify, `--latest=false`, `isLatest` check, never-backwards check,
   pruning, `DEV_KEEP` / `DEV_MAX_PER_DAY`. Add the workflow-text test and the `version.rs` ordering tests. Run steps 1–2
   of the throwaway test, measure the minutes, and settle the MSI-vs-NSIS question.
2. **DEV-CHANNEL-2 (infantry-ai): `os-app-dev.yml`.** Add the reusable workflow called from `rust-tests.yml` (and widen
   its `paths` to `app/**`). Add `'!os-app-v*-*'` to `os-app-release.yml`, the `DEV_EXCLUDED_PLUGINS` check, the text
   test and pruning. It runs against `bos-dev-test` only (throwaway step 3).
3. **DEV-CHANNEL-3: go live.** Point both workflows at `os-dev` / `bos-dev`, and add `"dev"` to the Infantry entry in
   `battalionOS-apps/catalog.json`. This needs the owner (below).
4. **DEV-CHANNEL-4 (BattalionOS): the OS update channel.** Add `os-channels.json`, the Armory BattalionOS row picker
   (Stable/Dev, default Stable), and "on a non-stable channel also read stable and offer the higher", for the OS and for
   apps.
5. **DEV-CHANNEL-5 (optional, later): Android dev.** The BattalionOS `versionCode` ×1000 scheme and a
   `bos-android-dev` feed. It is a scheme change that is expensive to reverse, so the owner decides first.

## 6. What needs the owner

* **Approve the workflow changes** in both repos: tickets 1 and 2 add or edit `.github/workflows/*`, and pushing them needs
  a token with the `workflow` scope.
* **Approve going live** (ticket 3): the first push to `bos-dev` / `os-dev`, and the edit to the outward-facing
  `battalionOS-apps` catalog.
* **Accept the CI minute cost** (section 3), or set `DEV_MAX_PER_DAY` lower.
* **Accept that dev releases are visible** on each repo's Releases page as prereleases, up to `DEV_KEEP` (5) at a time.
* **Decide on Android** (ticket 5), and whether `DEV_EXCLUDED_PLUGINS` should also guard the stable workflow.

## 7. Decisions that are expensive to reverse

* **The version shape `X.Y.Z-NNNNN`.** Once installs hold a dev version, any later scheme must still sort above it, or those
  installs are stuck until the next stable.
* **Using the stable signing key for dev.** Splitting keys later means a catalog and OS schema change and re-pinning on
  every install.
* **Feed addresses `bos-dev` / `os-dev`.** They get compiled into OS builds and written into the catalog. Renaming them
  strands installs on the old address.
* **An Android `versionCode` scheme change**, if taken: `versionCode` can only go up.
