# The OS wall (WALL-1)

An agent's shell commands cannot be parsed safely, so a hook alone is never a wall. The wall is enforced by Windows
itself: a session's whole process tree runs under a token that may write only the folders the guard allows.

## Off by default, on for one chat (WALL-OFF-1, 0.9.4)

The wall is OFF for every chat. The owner turns it on for ONE chosen chat and off again:

- In the app: the chat's tool menu, **Wall**. The dialog shows the switch and the wall log for that chat.
- By CLI: `infantry wall on|off|show <session-id>`; or `infantry settings set paths.wall.enabled true --scope session --session <id>`.
- The switch is the setting `paths.wall.enabled` at session scope. It is owner-only (`OWNER_ONLY_SETTING_KEYS`): an agent,
  script or hook is refused. A change applies when the chat next starts (restart it).

A chat with the wall off starts exactly as on 0.9.2: no wrapper, no label on any folder, nothing in the wall log. When a chat's
wall goes on, the daemon puts the Low label on the allowed folders itself, before the chat's program starts, and notes in
`wall-book.json` (state dir) which folders had no label: those are the chat's additions. When the wall goes off (the chat is
restarted without it, or ends) exactly those labels are removed again, except a folder another walled chat still uses.

The wall log is `<OS files folder>\Logs\wall\wall.log` (the state dir when no OS folder is known). Each line is
`<unix ms> session=<first 8> <facts>`: what was walled and how long labelling took, folders that could not be opened and why,
what the walled chat tried outside (tool and folders, answered by the owner), turn and exit facts with the kind, size and time
of the chat's last output. It holds no chat text and no secrets. If a walled chat draws nothing within
`limits.wall.silentSeconds` (60), the chat raises a card with the reason and the log path and offers to restart it with the wall off.

## What it is

`rust/crates/infantry-wall` holds the wall and `infantry-wall-exec.exe`, the wrapper a session's process is started
through. When the wall is on for the session (`paths.wall.enabled`, off by default), `HarnessDriver` copies the guard's allowed folders into
`ProcessSpec.wall`; the local runner (`infantry-runner-local`, `command()`) then starts the program as
`infantry-wall-exec --allow <folder>... -- <program> <args>`. If the wrapper is missing the session is **not started**.
It never runs unwalled. A session without the wall has `wall` empty and is started as always.

The wrapper does three things, all without administrator rights:

1. **Opens the allowed folders once.** On each folder it sets the Low mandatory label, inherited (`ensure_grant`). To be
   allowed to set a label the owner's own account first gets one `WRITE_OWNER` ACE on that folder (its own account, that
   one right). A folder that already carries the label is left alone. A folder that does not exist is skipped, never
   created. A folder the wall cannot open stays read-only for the session and the wrapper says so.
2. **Starts the program under a Low-integrity token** (`CreateProcessAsUser`; the same user, integrity level Low).
3. **Puts the tree in a job object** that kills it when the wrapper dies.

Why Low integrity. Windows refuses a Low process every write, create, rename, overwrite and **delete** on an object
labelled Medium or higher, and every ordinary file is Medium. So the whole PC is closed except what carries the Low
label. A shell redirect, PowerShell, Python, cargo, npm, git, a grandchild process, an 8.3 name, a `\\?\` path and a
`cd ..` all hit the same kernel check. The kernel also refuses a Low token the creation of junctions.

Tried and dropped: a *write-restricted* token with a restricting SID (it does not govern DELETE, and msys bash, the
Claude CLI's Bash tool, then fails creating its signal pipe), a *separate Windows user* (needs administrator rights, and
exFAT has no ACLs for it to be refused by), Claude Code's own *sandbox* (off on native Windows: "the Windows sandbox is
not active on this session (feature gate off)"), and an *AppContainer* (`--mode ac`, kept for measurement: it is the one
mode refused on exFAT, but it blocks the loopback network to the daemon without an administrator exemption).

## Owner approval

A "yes" in the place-guard window (`path_approval`, allow once) opens that folder for the rest of the session
(`open_for_session`: the same grant). When the session ends the daemon revokes it (`close_for_session`: the Low label and the
`WRITE_OWNER` ACE are removed), so the folder is as protected as before. A refusal, no answer or a timeout opens nothing.

## What it does not cover (named gaps)

- **A drive with no ACLs (FAT, exFAT).** Such a file system keeps no owner, ACL or label, so no token can be refused
  there. `infantry-wall-exec status` lists these drives (`uncovered_volumes`). On the owner's PC `D:` is exFAT: the wall
  does **not** protect it. Fix, owner's call: move the data to an NTFS volume, or run sessions in an AppContainer (the
  one measured mode that is refused on exFAT; it needs a one-time administrator loopback exemption so the session can
  reach the daemon, and read grants for the tools).
- **Reading.** The wall stops writes and deletes, not reads.
- **Low-labelled places.** The few folders Windows itself labels Low (`AppData\\LocalLow`, `Temp\\Low`, the browser caches
  `INetCache\\Low`) stay writable to a Low process: they are the sandbox's own playground, never the owner's data.
- **msys shell (Git Bash) and a Medium msys process.** The shared directory msys creates is owned by whoever started first. While an
  unwalled Git Bash is alive, a walled `bash.exe` fails with `NtCreateDirectoryObject ... 0xC0000022` until it exits.
  Fixed by WALL-2: with `--msys-dir DIR` (or `INFANTRY_WALL_MSYS_DIR`) the wrapper runs the walled tree's bash from a private copy of
  the msys runtime (its own shared-object namespace; mingw64 and the libraries are mounted back by `etc/fstab`) and points
  `CLAUDE_CODE_GIT_BASH_PATH` at it. The wall itself is unchanged. The daemon must set `INFANTRY_WALL_MSYS_DIR` to a folder under the OS folder.
- **A process the agent can ask a more privileged service to start** (the Docker engine as SYSTEM, a UAC elevation the
  owner clicks yes on). The escape test lists each; the Docker engine is only tested while it runs.
- **Off Windows** there is no wall yet (`wrap` returns the command unchanged); the hook guard is that platform's guard.

## Tests

`cargo test -p infantry-wall` (real children under the real wrapper, the disk is the oracle) and
`scripts/wall-escape-test.ps1` (the adversarial table: shell redirects, PowerShell, Python, cargo, npm, git, junctions,
short names, `\\?\` paths, `cd ..`, detached children, WMI, scheduled tasks, WSL, environment overrides, and the Claude
CLI's own Write, Edit, NotebookEdit and Bash tools).
