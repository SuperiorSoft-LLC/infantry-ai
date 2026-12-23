# OS-ASK-QUEUE-1: one OS queue for what agents and apps need from the owner

Status: design record, 2026-12-23. Design only; no code. Where this page and the code disagree, the code wins.

## 1. Problem

Today an agent that needs the owner reaches them through four separate doors: `infantry_ask` (option questions, mail
answer), tool-approval cards (`PendingPrompts`, answered by `prompt_response` / `infantry_prompt_answer`), the attention
list (`infantry_attention_raise`), and a separate permission prompt for folder access. Secrets live in the keystore and
are filled with `infantry secret render`, but nothing lets an agent *ask* for one. Each door has its own UI and rules,
and the owner has to go and look. Owner ruling: one queue, a BattalionOS window that pops up by itself.

## 2. What exists and is joined, not replaced

| Today | Becomes |
|---|---|
| `infantry_ask` / `question_ask` / `OwnerQuestion` (Infantry_Attention) | a request of kind `choose`; same ids, same mail-back thread `question:<id>` |
| Tool approval cards (`PendingPrompts`, `approvals.answer`) | a request of kind `approve`, posted by the harness host; same decisions `allow_once / allow_session / allow_always / deny` |
| Attention list (`attention_*`) | the queue's **history and inbox view**; an item with no input needed is kind `notice` |
| Keystore, `pluginSecrets`, `{{secret:NAME}}` | the **only** place a `secret` answer is written |
| Folder-permission prompt (BattalionOS shell; not in this repo, to be confirmed by the shell owner) | a request of kind `pick_path` or `approve` posted by the shell as a trusted poster |

The queue is a generalisation of `OwnerQuestion` (one table, a `kind` and a typed `spec`/`answer` pair), living in the
existing attention plugin's store; old frames (`question_ask`, `question_answer`, `prompt_response`, `attention_*`) stay
as thin aliases that read and write the same rows. Nothing is removed or rewritten (NO REDO).

## 3. The request

```
Request {
  id, createdAt, expiresAt?,
  poster   { kind: agent|app|host|owner-script, id, sessionId?, projectId? },   // stamped by the daemon, never by the poster
  kind     approve | choose | text | secret | pick_path | run | notice,
  title, body,                       // plain text, length-capped
  spec     { ...kind-specific },     // options, validation, default, mask, path filters, command template
  standing? { key, scope },          // makes "Always allow" offerable (section 6)
  delivery { mail | event | poll },  // how the poster hears back
  state    open | answered | cancelled | expired | superseded,
  answer?  { by, at, value }         // value redacted for kind=secret (see section 5)
}
```

Standard kinds (apps may use them as-is or override the renderer by id, via the existing UI slot mechanism):

| Kind | Window shows | Answer value |
|---|---|---|
| `approve` | text, Allow once / this session / Always / Deny | decision |
| `choose` | options (one or many), optional "other" box, a recommended mark | label(s) / text |
| `text` | free text box, optional regex/length | string |
| `secret` | masked box (passkey, password, token) | **never returned**; see section 5 |
| `pick_path` | file or folder picker, filters | a path the owner chose |
| `run` | shows the exact command, Run / Deny | exit code + capped output, returned to the asker |

`run` executes through `ProcessRunner` in the asker's own sandbox/worktree, only after the owner approves the exact
command line shown; the poster cannot change it after posting (the request is immutable once stored).

## 4. The window

- The OS owns one queue and one BattalionOS window (an in-app, themed window using `AhqAlertDialog`/`ModalBackdrop`
  conventions; never a native dialog). A new request when the window is closed opens it by itself, without stealing
  keyboard focus mid-typing (it appears and flashes; focus moves on first click). More requests stack as a list, oldest
  first, one detail pane; a count badge also shows in the tray and the attention tab.
- The window is a pure client of the queue: it subscribes to `request_*` events and sends `request_answer`. Every
  client (desktop, web, Android) renders the same request kinds; on a phone the push notification deep-links to it.
- A single "Quiet" setting (default off) defers the pop-up and only badges; defaults are settings, not code.

## 5. Secrets: box to keystore, the asker never sees it

1. `secret` request spec names a target keystore entry and field (`target: {entry, field}`), never a value.
2. The window posts the typed value over the owner-authenticated socket to the **daemon**, which writes it straight to
   the keystore (`SecretValue`, printed as `***`) and marks the request answered with `value: null`.
3. The asker receives only `{state: answered, stored: true, ref: "secret:NAME"}`. It uses it through the existing
   `{{secret:NAME}}` render path or a `daemon.secrets` grant; the value is never in mail, logs, events or history.
4. The target entry must be one the poster may write: an agent may only name entries under its own project/session
   namespace; the daemon rejects the request at post time otherwise.

## 6. Standing approvals ("Always allow")

A standing approval is a row `{key, scope, grantedAt, grantedBy, lastUsedAt, useCount}` where `key` is a canonical
string the daemon builds from the request (poster id, kind, action, normalised target such as tool + path prefix),
not text from the poster. A matching new request is answered by the daemon at once (state `answered`, `by: standing:<id>`)
and still lands in history. Rules: never offered for `secret` or `run` with free arguments; scope is project, role or
session; each has an optional expiry (setting, default none). The window has a "Standing" tab listing every grant with
Revoke; revoking affects only future requests. This replaces `allow_always` bookkeeping in `PendingPrompts` with one list.

## 7. Non-blocking delivery

Posting returns `{requestId}` at once. The agent carries on. The answer is delivered by the poster's chosen channel:
mail to the session in thread `request:<id>` (the proven `infantry_ask` path), an event for apps/scripts (`request_answered`
hook), and polling (`infantry_request get`). Expiry and a `defaultAfterMin` with a recommended answer (already in
`OwnerQuestion`) are kept; a default never applies to `approve`, `secret`, `run` or `pick_path`. A request of a session that
ends is marked `superseded` (as ATTN-STALE-1 does today).

## 8. Headless and phone

The queue is daemon state, the window is only one client. Headless: `infantry requests` (list), `infantry request answer
<id> ...`; secrets by `--stdin` so nothing lands in shell history. Phone: the same frames over the paired socket, plus push.
No client is required for a request to be stored, so the daemon never blocks on a missing window.

## 9. Trust: who may post, and why it cannot be faked or self-answered

- **Who may post**: any authenticated session (agents), plugins through `DaemonApi` (an action `requests.post` on a gate,
  default allow for `choose/text/notice`, ask-first for the rest), host components (harness approvals, shell). Rate and
  count caps per poster are named limit settings (`LimitRegistry`).
- **Provenance is stamped by the daemon** from the authenticated connection (session token, plugin id). A poster cannot
  set `poster`, cannot claim `host` kind, and cannot reuse another poster's `standing` key.
- **Rendering cannot be spoofed**: the window draws a fixed, non-poster-controlled header (poster name, kind, project)
  outside the poster's text area; poster text is plain text (no markdown/links/HTML), length capped; the secret and
  approve chrome is drawn by the window, never by the poster.
- **Answering is owner-only**: `request_answer` is accepted only on the owner's authenticated client channel (the
  desktop/web/phone socket bound by the owner token, or the owner CLI token). Agent sessions' tokens cannot call it and
  there is no MCP tool for it. This tightens today's `infantry_prompt_answer`, which lets a pm session answer other
  sessions' cards: first slice keeps that tool but routes it through the same check and never for `secret`/`run`/`pick_path`.
  A poster can never answer its own request (kept from the current no-self-approval rule).
- **Window input is not injectable**: agents have no desktop synthetic input (existing hard rule), and the window takes
  answers only from the owner's click/keystroke events inside the OS shell.
- **Audit**: every post, answer, standing grant and revoke is a history row (without secret values).

## 10. Options considered (trade-offs)

| Choice | Option A | Option B | Pick and why |
|---|---|---|---|
| Where it lives | new core "queue" module | generalise the Attention plugin store | **B**: smallest, reuses ids/mail/UI; core only gains a generic gate action. Cost to reverse: low until a second plugin depends on the `request_*` frames, then high (the wire shape). |
| Kinds | closed list | closed standard list + app-registered kinds with a UI renderer id | **Start closed, leave the `kind` string open**; a custom kind is a slot later. |
| Secret path | return the value to a trusted agent | write-only to keystore | **Write-only**: the owner's firm rule; hard to retrofit, so decided now. |
| Standing key | free text from poster | daemon-built canonical key | **Daemon-built**: a poster-chosen key could widen a grant. Expensive to reverse (granted rows). |
| Pop-up | native dialog | in-app BattalionOS window | **In-app window**, per owner. |

Expensive to reverse: the `request`/`answer` wire shape, the standing-key canonicalisation, and the rule that a secret
value never leaves the keystore path. Everything else (window layout, defaults, kinds) is cheap.

## 11. Smallest first slice

1. Add `kind` (`choose` | `approve`) and `spec` to the existing `owner_questions` row and one `request_*` event stream;
   keep `question_*` frames as aliases. (Joins `infantry_ask` and tool approvals into one list.)
2. The pop-up window: opens itself on a new open request, stacked list + detail, answers `choose` and `approve` only.
3. Owner-only answer check on the socket (also for the existing prompt answer path).
4. Test later: `secret` (keystore write, no echo anywhere), `standing` list/revoke, `pick_path`, `run`, phone push, headless CLI.

Slices after: `text`, `secret`, standing approvals, `pick_path`/shell folder prompt as a trusted poster, `run`.

## 12. Open points for the lead

- The BattalionOS folder-permission prompt is not in this repository; its current owner/shape must be confirmed before
  slice 4.
- Whether `infantry_prompt_answer` for pm sessions stays (this design keeps it for `approve`/`choose` only).

## 13. Owner rulings of 2026-12-23 and what the first slice built (OS-ASK-QUEUE-2)

Rulings (verbatim): "it should be a wide array of inputs, the inputs are abstract and agents can title and name them for
whatever input or privilege they need"; "this is not bound to a secret box, it can be a password, a key, a secret or
anything"; "needs to be in a window popup". They change sections 3 and 5:

- **A request is a titled form the asker composes**, not a request of one fixed kind. Any number of fields, each named and
  labelled by the asker, each an abstract input kind from an open registry (`requests::kinds`): `text`, `choose`,
  `approve`, `hidden`. The `kind` is a string; a new kind is one registry entry and one renderer. The fixed kinds
  `secret`, `pick_path`, `run` of section 3 are no longer request kinds: a `hidden` field replaces `secret`, and the
  others will be input kinds (`path`, `command`) when built.
- **`hidden` is generic** (password, key, token, anything). The typed value goes to the keystore as the `value` field of
  `ask.<asker>.<field>` (the asker's own namespace, in the asker's project scope); the asker gets `secret:<entry>` only.
  Nothing in the names or code says what it is for.
- The window is a floating BattalionOS window (not a modal, so it never takes keyboard focus), opened by a new request.

Built: `rust/crates/infantry-mail/src/notify/requests.rs` (store `os_requests`, service `OsRequests`), frames
`request_post` / `request_list` / `request_answer` / `request_cancel` and the `request` push (`RequestsUnit` in
`notify/units.rs`), wiring in `infantry-daemon/src/compose/mod.rs`, the client store `app/packages/client/src/stores/requests.ts`
and the window `app/shell/src/components/requests/request-window.tsx`. `request_list` joins open owner questions (`q:<id>`)
and pending prompts (`p:<id>`) into the same queue and `request_answer` routes them to their existing answer paths; the
old frames are unchanged. Answering needs the owner's connection (`ctx.owner`) and no session id; the daemon stamps the
poster from the connection's session. Not in this slice: standing approvals, run, file/folder input, phone push, an MCP
tool for posting (agents post the `request_post` frame), and session-end orphaning of requests (`orphan_session` exists,
like the questions' one it is not yet called by the daemon).

## 14. OS-ASK-QUEUE-3: the agent command, orphan cleanup, window tried

- **Post command**: the agent tool `infantry_request` (ops `post|get|list|cancel`, in `compose/agent_tools.json`) and the CLI
  `infantry request post --body <form json|-> | get <id> | list | cancel <id>` (`cli/cmd_request.rs`). Both are
  non-blocking and return a `requestId`; the answer reaches the asking session as a delivered mail (thread
  `request:<id>`) and `get` reads state and values. A new frame `request_get` serves `get`: an agent session reads only its own
  request. There is no answer op and no `request_answer` path for an agent session (owner connection only); a hidden field
  returns only `secret:<entry>`.
- **Orphans**: `RequestOrphans` (a session observer, `compose/adapters.rs`) calls `OsRequests::orphan_session` when a session's
  process exits; its open requests become `superseded`. The owner questions' `orphan_session` is still not called (not in scope).
- **Window tried** headless (Chromium headless shell, throwaway daemon on 18951, nothing on the owner's screen): it opens by itself,
  three requests stack, text/choose/multi-choose/approve/hidden are answered, the hidden value is in no page text, DOM, reply,
  database or log. Two window bugs found and fixed: the Send/Decline buttons were pushed out of view by a long form (they are now a
  footer outside the scrolling fields), and a `<label>` around the option buttons named each button after the whole field and
  made a click on the label press the first option (now a `div`).
- **Not done**: a live-session mail round trip was not run (it needs a real harness turn); the unit tests cover the mail body.

## 15. OS-ASK-QUEUE-6: Infantry forwards agent requests to the OS queue

Inside BattalionOS the OS owns the owner's queue (BattalionOS `docs/plans/OS-ASK-QUEUE.md`, `ask.*`). `infantry_request` and
`infantry request` are unchanged for the agent; the daemon decides where the request goes.

- **Inside the OS** (`BATTALION_CONTRACT`, `BATTALION_OS_URL`, `BATTALION_APP_ID` and the token file are set, loopback only):
  `OsRequests::post` calls `ask.post` through `OsAskClient` (`infantry-daemon/src/os_app.rs`, `POST <osUrl>/v1/call` as this app).
  `onBehalf {id, name}` is stamped by the daemon from the session (id from the agent or session address, name from the role); a
  forged `onBehalf` in the agent's form is never read. `get`, `list` and `cancel` call `ask.get` / `ask.cancel` with `agent` set
  to that id, so an agent sees only its own. A hidden field is posted with `keep: save` and a `store` name in the asker's own
  namespace (`ask.<asker>.<field>`): the OS keystore holds the value and the asker gets the OS's mark (`saved:<name>`), never the value.
- **One pop-up**: a forwarded request is not stored in the daemon's own queue (`os_requests`); it is kept in `os_forwarded` (the
  asker's own record, for `get`/`list` and the mail). `request_list` for the owner shows the daemon's own queue only.
- **The answer reaches the session**: a daemon timer (`poll_forwarded`, `RequestLimits::forward_poll_ms`) reads `ask.get` for every
  open forwarded request and mails the asking session once, in thread `request:<id>` (answered, declined, cancelled, or lost if the
  OS restarted and dropped it). `get` also syncs. There is no answer path for an agent: the daemon's `request_answer` stays
  owner-only and the OS has no answering call in `ask.*`.
- **Fallback**: when the OS does not offer `ask.*` (older OS: error `unknown`), cannot be reached (`transport`), or does not accept
  the app (`auth`), the post goes to the daemon's own queue and window exactly as before, so installing in either order works. A
  refusal such as the per-asker cap is returned to the agent, not retried in the other queue.
- **Ending a session** withdraws its open forwarded requests at the OS (`ask.cancel`).
- **Not covered**: a hidden value saved to the OS keystore is not in Infantry's own keystore, so `{{secret:NAME}}` does not resolve
  it yet; `once` (use once, `ask.take`) is not used by agents; a live harness mail round trip and the window on a screen were not run.
