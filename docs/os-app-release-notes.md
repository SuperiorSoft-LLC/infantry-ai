Infantry AI 0.8.23 as a BattalionOS app.

What changed for you:
- `infantry send` shows the daemon's real answer. It no longer reports "did not answer within 60000ms" for mail that arrived, and mail handed over in that answer is shown instead of lost.
- The same mail sent twice in a row within two minutes arrives once (setting `limits.mail.duplicateWindowSec`, 0 = off).
- Mail from one sender arrives in the order it was sent, and an agent that hangs no longer holds up everybody else's mail.
- A script that rewrites one incoming mail no longer makes other waiting mail disappear.
- The mail limits in the settings now work: messages per sender, the time window and messages per conversation (`limits.mail.perSenderPerWindow`, `windowMinutes`, `maxPerThread`). Until you change them, nothing is different.
- An agent that an update or restart interrupts in its very first turn continues its conversation instead of starting over (from the first restart after 0.8.23 on).
- Plugin pages such as Triggers load in BattalionOS on your own PC. This needs the BattalionOS version that gives each app its own address.
- On Linux: the Node.js install checks that the download starts before it says "ready", and a restart right after use no longer fails on a busy port.
