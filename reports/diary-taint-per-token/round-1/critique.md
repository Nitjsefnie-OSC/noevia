# UI Polish Round 1 — Critique

- **Date:** 2026-12-21
- **Screenshots:** 12 captured across `1280x800` (dark + light) and `360x800` (dark) covering all 6 states + confirm dialog.
- **Checks:** Zero horizontal overflow, zero external network requests, zero console/page errors.

## Findings to Fix in Round 2
1. **Mobile (`360x800-dark-ready.png`):** Long 32-character token label (`averylongsyntheticconsumerlabel1`) wraps mid-word beside the `Clear lock` button, squeezing the metadata column to ~160px. Stack the `Clear lock` button below the metadata on `< sm` viewports (`flex-col sm:flex-row`, button `w-full sm:w-auto`) so labels and cooldown text get full card width and a generous touch target.
2. **Whole-account & per-token button clarity:** Add subtle `border border-border` to the Clear button so disabled state during cooldown reads unmistakably as a button control, and add `aria-describedby` pointing to the cooldown / active-grant helper text for screen readers.
3. **Typography alignment:** Apply `tabular-nums` to timestamps and remaining cooldown labels so minute ticks never shift text horizontally.
4. **Light-mode QA check:** `1280x800-light-*.png` rendered dark theme because the stub server defaults account theme to dark regardless of `colorScheme`. Update QA harness to also force light theme explicitly via `theme` preference so Round 2 verifies real light-mode WCAG contrast.
