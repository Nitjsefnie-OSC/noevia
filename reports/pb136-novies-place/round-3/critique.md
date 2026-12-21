# PB136 Novie's Place — Round 3 Visual Critique

Viewports inspected: `1280x720-dark-stale.png`, `390x844-dark-stale.png`, `1280x720-light-settings-note.png`, `820x1180-de-DE-header.png`.

## Verified fixed from Round 2
- Single DOM tree caption header using flex `order-*` renders identically to Round 2 on desktop and phone with `staleCount === 1` on every checked viewport.
- Settings `Diary-read lock (24 hours)` card spacing looks balanced and calm.
- German tablet (`820x1180`) two-row header has clean breathing room and zero collisions.
- Zero unexpected console errors, zero page errors, zero external requests on clean synthetic snapshots, and injected `<script>` blocked (`window.__pwned === null`) by direct `CSP: sandbox;`.

## Findings to address in Round 4
1. **Minor polish — Numeric stability (`WorkspaceBar.tsx`):** Add `tabular-nums` to the relative age readout (`2h ago` / `9d ago`) so width does not shift as minutes/hours tick.
2. **Test precision — Hostile-HTML CSP block assertion (`pb136-novies-place.cjs`):** Playwright fires `request` before CSP cancels the load. Assert zero external `response` / `requestfinished` events and verify `requestfailed` recorded `ERR_BLOCKED_BY_CSP` for `https://evil.invalid/x.png`.
