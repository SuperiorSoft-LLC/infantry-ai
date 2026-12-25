Infantry AI 0.9.4 (a safe test build of the wall) as a BattalionOS app.

- The wall is now OFF for every chat, exactly as in 0.9.2. You can turn it on for ONE chat of your choice (the chat's tool menu, "Wall") and off again. Only you can: an agent cannot.
- A chat with the wall off starts exactly as before: nothing is marked on your disk, nothing is logged. When you turn the wall off for a chat, the marks that chat's wall added are taken away again.
- A readable wall log (in your Infantry AI files folder, under Logs/wall) says what was walled, what was blocked, and why a chat shows nothing. If a chat with the wall on draws nothing for 60 seconds, it tells you where the log is and offers to restart it with the wall off.
- Fixes: claude's "Trust this repository" question is answered; Git Bash starts inside the wall while another Git Bash is open; an agent with no one to ask is now read-only instead of allowed to do everything.
- The wall protects drives that keep file permissions (NTFS, normally C:). A drive without them, such as an exFAT D: drive, is NOT protected.
- Everything else is as in 0.9.3.

Infantry AI 0.9.5.1 (everything 0.9.5 lost from 0.9.4 is back) as a BattalionOS app.

- 0.9.5 was built from a line that never had the work of 0.8.15 to 0.9.4. This build merges that line back onto 0.9.5: subtasks (tools, checklist and progress bar), `infantry_app_action`, the folder guard and build root, plan mode, ticket archive and delete, the notifications and milestone tools, session_act and session_read for scripts, and the rest of 0.9.4. The wall is OFF by default, exactly as in 0.9.4.
- Kept from 0.9.5: the request queue (`infantry_request`) with the forwarding to the OS, and the temp and build folders inside the BattalionOS files folder.
- New rule, on by default: a ticket with no subtasks cannot be started by any path (start, move, assign, the agent queue, spawn with a ticket). The refusal says so in plain words. Only you can turn it off (setting `tickets.requireSubtasks`).
- Not in this build: NO-STALL-1 (a worker that stops with open subtasks is woken by the daemon). It was never built; its ticket is still in the backlog.

