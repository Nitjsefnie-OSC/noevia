# PB136 Novie's Place — Round 2 Visual Critique

Viewports inspected: `1280x720-dark-stale.png`, `1280x720-light-missing.png`, `1280x720-light-invalid.png`, `1280x720-light-settings-note.png`, `390x844-light-stale.png`, `390x844-dark-stale.png`.

## Verified fixed from Round 1
- Dark mode card contrast in the synthetic snapshot is now crisp and readable (`1280x720-dark-stale.png`, `390x844-dark-stale.png`).
- Phone stale caption bar (`390x844`) now shows the full caption on row 2 without crushed truncation.
- `Waves` (missing), `ShieldAlert` (invalid), and `Info` (Settings note) icons look calm and native.
- Logged console errors confirmed as optional stub-server routes (`/version.json`, `/api/model-library`, `/api/inference/queue`, and initial pre-sign-in `401 /api/auth/session`) — zero JS/React/CSP/workspace errors.

## Findings to fix in Round 3
1. **Medium — Duplicate DOM nodes in caption header (`WorkspaceBar.tsx`):** The responsive caption bar rendered `ageShort` and `staleLabel` twice (`sm:hidden` and `hidden sm:flex`). Collapse into a single DOM tree using flex `order-*` so there is exactly one `[data-novies-place-stale]` node and cleaner screen-reader markup.
2. **Low — Settings note spacing (`ServiceTokensPane.tsx`):** Give `diary-lock-note` slightly calmer internal rhythm (`p-3.5` and `mt-1.5` after the title).
3. **Low — Hostile HTML sandbox verification in Playwright:** Add an isolated browser check confirming that an injected `<script>` inside `/app/novies-place/` is blocked from executing by `CSP: sandbox;` and `iframe sandbox=""`, and enable `QA_VERSION` / `QA_LIBRARY` in the stub so Playwright reports cleanly.
