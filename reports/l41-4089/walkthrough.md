# #4089 walkthrough: what agents may do (head 0485fbcf7)

Live in a real browser against the local QA stub, which follows the server's real rules. Synthetic account only (`qa-v2`). Settings → Providers is where the person lands; steps are what they would click.

| Goal | What was done | Clicks | Result |
|---|---|---|---|
| "I don't want a coding agent running commands on my own." | Settings search: typed "permissions" → Providers listed first → Providers → **Coding agents** → **What agents may do** → **Never** on *Run commands*. | 4 and one word of typing | "Saved" shown. The server stored `shell: never` (read back from `GET /api/code/policy`); every other row unchanged. |
| "Can I let agents edit files without asking?" | Looked at *Edit project files* and *Run commands*. | 0 | *Always* is greyed on the three write rows, each marked "Writes always ask"; nothing to hunt for. The same request sent straight to the server is refused (400, "Writes always ask first, so they cannot be set to Always.") and nothing is stored. |
| "What does each word mean?" | Read the line above the list. | 0 | "Always runs without asking, Ask shows you a card first, Never blocks it." |

Longest path 4 clicks, two levels (Providers, then Coding agents); no core action more than 2 submenus deep. No ux-blocker.

Phones: Settings → Accounts & AI at 390×844 and 568×320 carries the same panel under the Agent providers card (round 3, `r3/`); the touch rows are full height and nothing overflows (`layout.txt`: no sideways scroll, no cut text, no short buttons at any of the five sizes, dark and light).

## Round 4 (r2 of the review): Never now reaches the agent's own settings

Same synthetic account and path. What changed on screen: *Use the internet* and *Use connected tools* now show "Always asks first, for now" and their Always choice is greyed out (Ask and Never still work), like the write rows. The sentence at the top gained: "If an agent still does something you set to Never without asking, the task is stopped." Screenshots in `r4/` at 1280×720 (dark and light), 1440×900, 390×844, 568×320, 820×1180: no sideways scroll, nothing cut off, no short buttons. Path length is unchanged (4 clicks from search to a Never on Run commands), so still no ux-blocker.
