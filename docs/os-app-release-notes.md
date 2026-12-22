Infantry AI 0.9.2 as a BattalionOS app.

- Agents can now work only in folders you allow (the folder guard is on by default). Projects live inside your BattalionOS Files folder; when an agent tries to write anywhere else, a window asks you, and Deny blocks it.
- This update also turns on "legacy project folders" once, so tickets already running in a project's own .worktrees folder keep working. It is a normal setting: turn it off in Settings after you have moved them.
- Builds and caches now go to a build root inside your BattalionOS Files folder (Dev/work/build-root by default, or the setting you choose), not into AppData or temp.
- New permission window: a session that needs a folder or a decision asks you and waits.
- Tickets can have subtasks.
- New ticket rules decide who gets a ticket and what it must have before it starts.
- Everything else is as in 0.9.1.
