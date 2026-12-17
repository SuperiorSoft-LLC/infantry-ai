Infantry AI 0.9.0 as a BattalionOS app.

What changed for you:
- The Usage panel now has a card for PI that shows your prepaid credit: how much is left and how much has been spent, in the account's currency. "Left" comes from the live balance when PI is signed in (or the last good reading, marked stale); "spent" comes from PI's local session records. When a figure is unknown it says why instead of showing 0.
- You can enter the figures yourself with "Override balance" on the PI card, or `infantry usage balance pi <left> <spent|-> <currency> [hours]` and `infantry usage clear-balance pi`. An override lasts the hours you give (2 by default).
- Claude's usage meter is unchanged: the same card, numbers and text as in 0.8.23.
