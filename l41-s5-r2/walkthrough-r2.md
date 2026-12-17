# S5 r2 walkthrough: public key service and a member (head 21eb8e3bc7c0af74c579de06fdaceabbff5ea7e9)

Live in a real browser against the local QA stub, which now follows the real routes: a public address typed with no saved row is refused (400), a member's test needs a row of their own (403), and a member may save only approved addresses. Synthetic accounts only (`qa-v2` administrator, `qa-member`). Plain-English goals; no deep links; the steps are what a person would click.

| Goal | Who | What was done | Clicks | Result |
|---|---|---|---|---|
| "I have an OpenRouter key, add it." | administrator | Add provider, OpenRouter tile, Continue, type the key, Connect this service | 4 and the key | Saved first, tested by its own id, shown as Connected. (r1 failed here against the real server: the first test was refused.) |
| "I have an OpenRouter key, add it." | member | The same steps | 4 and the key | Said up front: "An administrator may need to approve the address of a service you add." Then refused with the server's own sentence ("Provider origin is not approved for member connections; contact an administrator."). No Share box. The key stays typed, Connect works again, nothing is left in the list. |
| "Go back." | member | Escape | 1 | Back to step 2, Settings stays open (a second Escape goes to the grid; from the grid it closes the steps). |
| "My team runs a service the administrator approved." | member | Another service, name it, Continue, type the approved address, Enter | 3 and typing | Saved for themselves and listed as Connected. |

No core action needed more than 4 clicks or two menus. No ux-blocker.

Found while walking, fixed before this head: Escape after a refused Connect closed Settings (the disabled Connect button had dropped the cursor to the page). Connect now stays focusable while it works.

Phones: Accounts & AI at 390x844 and 568x320 is unchanged by this slice; one final-head shot of its Add form is in `round-7/` (`r7-12-phone-add-service-*.png`), captured with the fixed locator (no step was skipped in `layout.txt`).
