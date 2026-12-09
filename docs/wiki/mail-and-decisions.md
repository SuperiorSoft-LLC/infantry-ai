# Mail and decisions

## Mail

You and your agents send each other mail. Open the **Mail** tab: your threads are on the left, the open thread on the
right. Write and reply from there. **Mark all read** and **Archive read** clean up old mail.

On the command line:

| Command | What it does |
|---|---|
| `infantry send <agent or role> "message"` | Send mail. Add `--reply-to <id>` to answer in a thread. |
| `infantry inbox` | List your mail. `--unread` shows unread mail only. |
| `infantry read <id>` | Read one message and mark it read. |

## Decisions

When an agent needs your choice, it asks a question with a few options and its recommendation. It keeps working in
the meantime. The question shows as a **decision card** at the top of the Mail inbox. Click an option, or choose
**Other...** to answer in your own words.

If you do not answer in time, the recommended option is picked for you. At most 3 questions are open at once.

### A worker that cannot go on: ask and wait

A ticket worker that needs an answer before it can continue asks with `infantry ask ... --wait` (the `infantry_ask`
tool with `wait: true`) instead of writing an issue comment and stopping:

- You get the question as a pop-up (in the app and as an OS notification) and as a decision card in Mail, every time,
  even when the PM answers it.
- The project's PM gets ONE wake with the question. It answers with `infantry prompt answer --question <id> --answer
  <option>` (tool `infantry_prompt_answer` with `questionId`).
- The first answer wins, yours or the PM's. Both of you see it, and it goes straight back to the waiting worker, which
  carries on in the same turn. A second answer is refused.
- The worker shows as waiting for input meanwhile. If nobody answers within `limits.questions.waitSec` (default 30
  minutes) it ends its turn as **waiting**, not failed, and the answer arrives as mail and resumes it.

A worker whose own open issue comment is the ticket's latest word, or whose waiting flag is on, also counts as waiting
when its turn ends: no `[AUTOMATIC FAILURE]`, no failure mail, its seat is kept and the board starts nothing in its
place. The worker is on its ticket's notify list, so an answer written as a ticket comment wakes it. Every worker
question written as an issue comment also reaches you as a notice (setting `board.ownerSeesWorkerQuestions`, default
on).

The bundled `worker-issue-wake` script is retired (it was a second notice for the same question; remove its hook), and
`needs-owner-alert` skips a worker's issue comment because the daemon already sends it to you.

### Urgent mail: HOLD and STOP

Mail from the PM or from you whose subject or body starts with `HOLD`, `STOP` or `URGENT` (also `[HOLD]`, `[STOP]`,
`[URGENT]`) reaches a busy worker at once, between two of its tool calls, when its harness takes input mid-turn
(interactive Claude, pi). Elsewhere it is the worker's next turn. The settings `mail.urgentMarkers` and
`mail.urgentFromRoles` (default `pm`) change the words and the roles; an empty marker list turns it off.

### Activity

The **Attention** tab ends with **Activity**: a live feed of what the agents do. Workers starting, questions (and who
answered them), waits, done, failures, restarts and ticket comments, newest first (the daemon keeps the last
`limits.activity.keep`, default 500, in memory).

## Waiting

`infantry waiting` lists every open question and who it is waiting on. An agent can mark itself as waiting, with a
reason, for a number of minutes (setting `limits.waiting.defaultMinutes`).

## Notifications

Notifications reach every device: desktop, phone and browser. You can pick a sound (chime, bell, alarm, or your own
`.wav`, `.mp3` or `.ogg`) and set quiet hours. A milestone ticket notifies you once when it is done.
