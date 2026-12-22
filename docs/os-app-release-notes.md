Infantry AI 0.9.3 as a BattalionOS app.

- Agents now run behind a real write wall that Windows itself enforces: a session, and every program it starts, can write only in the folders you allow. Before, only Infantry's own tools checked; now a command run by an agent cannot write outside them either.
- Git Bash works inside the wall, also while another Git Bash is open on your PC.
- The wall protects drives that keep file permissions (NTFS, normally C:). A drive without them, such as an exFAT D: drive, is NOT protected: the wall does not mark it, and an agent could write there. Keep your projects and work folders on C:.
- Everything else is as in 0.9.2.
