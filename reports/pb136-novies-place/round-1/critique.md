# PB136 Novie's Place — Round 1 Visual Critique

Viewports inspected: `1280x720`, `1440x900`, `390x844`, `568x320`, `820x1180` (touch), light + dark themes, plus `de-DE` header stress check.

## Automated checks
- 63/64 checks passed: direct `/app/novies-place/` CSP carries `sandbox;`, zero overflow on all 5 viewports, zero header collisions across `en-GB`, `de-DE`, `fr-FR`, `es-ES`, `nl-NL`, `sandbox=""` + `referrerPolicy="no-referrer"`, phone More sheet tile `83.5x68.8px` (>= 44x44px), zero external requests, zero page errors.
- 1 failed check: console `404`/`401` messages from optional stub-server endpoints (to diagnose URLs in Round 2).

## Findings to fix in Round 2
1. **High — Dark mode card contrast in synthetic snapshot (`1280x720-dark-stale.png`):** `@media (prefers-color-scheme: dark)` appeared *before* base `.card`/`.obj`/`.muted` rules in `v2-stub-server.cjs`, so cards stayed white with light text in dark mode. Move the dark-mode media block after base rules.
2. **Medium — Phone stale caption bar wrapping (`390x844-light-stale.png`):** On narrow screens, `Latest visit:` stayed on row 1 beside `9d ago` and the stale badge while the caption wrapped and truncated aggressively (`Low mist cleared before n...`). Switch to a clean two-row stacked layout below `sm` (label + metadata/badge on row 1, full-width caption with `line-clamp-2` on row 2) and keep the single-row bar on `sm+`.
3. **Low — Empty / invalid state affordance (`1280x720-light-missing.png`, `1280x720-light-invalid.png`):** Add calm `Waves` (missing) and `ShieldAlert` (invalid) icons for quicker visual distinction.
4. **Low — Settings note scannability (`1280x720-light-settings-note.png`):** Add a subtle `Info` icon beside `Diary-read lock (24 hours)`.
