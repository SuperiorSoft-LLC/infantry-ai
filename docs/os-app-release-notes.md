Infantry AI 0.8.22 as a BattalionOS app.

What changed for you:
- An agent's card shows when it really last worked: a PM that took a turn minutes ago no longer reads "17h ago".
- The card's time also counts an agent's ticket workers that were removed after their ticket.
- A deleted, emptied (zero-byte) or broken agent CLI reads broken, not "installed"; Repair reinstalls it, Remove works on it, and a session start on it is refused with the reason before any session is made.
- The "N background" count on a card drops tasks that no longer run.
