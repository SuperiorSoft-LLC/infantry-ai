Infantry AI 0.9.4 (a safe test build of the wall) as a BattalionOS app.

- The wall is now OFF for every chat, exactly as in 0.9.2. You can turn it on for ONE chat of your choice (the chat's tool menu, "Wall") and off again. Only you can: an agent cannot.
- A chat with the wall off starts exactly as before: nothing is marked on your disk, nothing is logged. When you turn the wall off for a chat, the marks that chat's wall added are taken away again.
- A readable wall log (in your Infantry AI files folder, under Logs/wall) says what was walled, what was blocked, and why a chat shows nothing. If a chat with the wall on draws nothing for 60 seconds, it tells you where the log is and offers to restart it with the wall off.
- Fixes: claude's "Trust this repository" question is answered; Git Bash starts inside the wall while another Git Bash is open; an agent with no one to ask is now read-only instead of allowed to do everything.
- The wall protects drives that keep file permissions (NTFS, normally C:). A drive without them, such as an exFAT D: drive, is NOT protected.
- Everything else is as in 0.9.3.
