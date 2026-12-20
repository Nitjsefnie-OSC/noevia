# Noevia Web v2 Motion Audit

Scope: read-only audit of `web/src/v2/` before PR 1 (`feat/web-v2-motion-foundation`).

## Library & Baseline Inventory

- **Third-party motion libraries:** None. No `framer-motion`, `motion/react`, `gsap`, `react-spring`, `animejs`, or `@formkit/auto-animate` imports exist anywhere in `web/src/v2/`.
- **CSS animation tooling:** `tw-animate-css` (`^1.4.0`) imported at `tokens.css:14`. Radix UI (`^1.8.1`) drives dialogs, sheets, popovers, dropdown menus, selects, tooltips, tabs, switches, and collapsibles. Vaul (`^1.1.2`) drives mobile bottom drawers (`components/ui/drawer.tsx`).
- **Existing CSS keyframes in `web/src/v2/`:**
  1. `tokens.css:599` — `@keyframes message-in` (`450ms var(--ease-enter)`, `opacity: 0; scale: 0.92; translate: 0 6px`)
  2. `tokens.css:605` — `@keyframes engine-flow` (`1.35s linear infinite`, `translate: -17% 0` -> `100% 0`)
  3. `tokens.css:957` — `@keyframes model-picker-in` (one-off popover enter, `transform: scale(0.97)`)
  4. `prototype.css:117` — `@keyframes mark-wake` (`--dur-wake: 640ms`, `scale(.4) -> scale(1.18) -> scale(1)` overshoot)
- **Existing custom duration/easing tokens (`tokens.css`):**
  - Declared **twice**: lines 73-82 (`--dur-instant: 60ms`, `--dur-fast: 120ms`, `--dur-base: 200ms`, `--dur-wake: 640ms`, `--dur-sheet: 300ms`, `--ease-out`, `--ease-snap`, `--ease-enter`, `--ease-in-out`) and duplicated at lines 417-424 with different decimal formatting.
  - `@utility duration-{instant,fast,base,sheet}` (`tokens.css:612-615`) only set `transition-duration`, **not** `animation-duration` (nor `--tw-animation-duration`), so Radix `data-[state=*]:animate-in/out` silently ran at `tw-animate-css`'s 150ms default instead of the token durations.
- **Global reduced-motion handling:**
  - `tokens.css:481-490` (`@media (prefers-reduced-motion: reduce)`) and `tokens.css:492-498` (`:root[data-motion="reduce"]`) set `--dur-*` to `0ms` and `animation-duration: 0ms !important; transition-duration: 0ms !important;`, without resetting `animation-delay`, `transition-delay`, or `animation-iteration-count`, and leaving stale `:root:not([data-motion="full"])` selectors at `tokens.css:930` and `prototype.css:197`.
- **Imperative `requestAnimationFrame` loops:**
  - `surfaces/EngineAnimation.tsx:93,96,100,216` — guards against reduced motion and hidden tab (`document.visibilityState`).
  - Focus/scroll scheduling only in `lib/focus-return.ts:41`, `shell/Rail.tsx:635,694,696`, `shell/ProvidersSection.tsx:162`, `shell/SurfaceLayout.tsx:65`, `shell/ProvidersModelsPane.tsx:165`, `shell/SettingsPage.tsx:359,622`, `surfaces/DiaryFileEditor.tsx:233`.

## Ranked Audit Findings (by user impact)

### P0 — Addressed in PR 1 (this PR)

1. **Broken overlay animation duration wiring & missing exit curves (`dialog.tsx`, `alert-dialog.tsx`, `sheet.tsx`, `tokens.css:612-615`).**
   `duration-base` and `duration-sheet` only set `transition-duration`, never `animation-duration`. Dialogs and sheets silently fell back to 150ms defaults, `AlertDialog` had **zero** exit animation, and exits were never faster than entries.
2. **Chat message arrival feels sluggish/rubbery on user turns and absent on assistant turns + no streaming caret (`surfaces/Chat.tsx:332-335,457`, `tokens.css:599`).**
   User bubbles animated with `450ms` + `scale(0.92)` (almost 2x the 240ms entry cap, bouncy). Assistant messages popped in with zero arrival motion and had no non-jank streaming caret while tokens stream. Waiting status pulse on `Chat.tsx:335` lacked `motion-reduce:animate-none`.
3. **Popovers, dropdown menus, selects, and tooltips snap in/out with zero motion and ignore trigger origin (`popover.tsx`, `dropdown-menu.tsx`, `select.tsx`, `tooltip.tsx`).**
   All four primitives opened and closed instantly (only `ModelPicker` hacked a one-off `@keyframes model-picker-in` at `tokens.css:957`). None wired Radix's `--radix-*-content-transform-origin` for trigger-anchored scaling.
4. **Phone More sheet / bottom drawer lacks unified enter/exit motion (`components/ui/drawer.tsx`, `components/ui/sheet.tsx`).**
   Side sheets had the `duration-sheet` mismatch; Vaul `DrawerContent` and `Drawer.Overlay` lacked shared enter/exit token styling aligned with the 240ms/180ms budget.
5. **No shared toast primitive and abrupt status/undo notices (`shell/AppShell.tsx:355`, `surfaces/ProviderDetail.tsx:354`).**
   `web/src/v2/components/ui/` had no toast component at all. Entry notices and undo toasts appeared/vanished instantaneously.
6. **Desktop buttons lack press feedback (`components/ui/button.tsx`).**
   `Button` only transitioned colors on desktop; `.press` (`scale(.97)`) was scoped strictly to `max-md:press` and omitted from icon/icon-sm/round/chip sizes.
7. **Abrupt route and tab switches (`shell/AppShell.tsx:369`, `components/ui/tabs.tsx`).**
   Switching top-level surfaces (`SurfaceView`) or Radix `TabsContent` swapped DOM instantly with zero orientation fade/slide.

### P1 — Remaining for PR 2

8. **Layout-thrashing `transition-width` on desktop rail, progress bar, and context meter (`shell/Rail.tsx:1119`, `components/ui/progress.tsx:9`, `components/ContextMeter.tsx:37`).**
   Animating `width` forces layout recalculation every frame. Replace progress/meter fills with GPU `transform: scaleX()` + `transform-origin: left` and rethink rail collapse transition to avoid layout thrash on low-power devices.
9. **Collapsible disclosures pop open/closed instantly (`components/ui/collapsible.tsx`, `surfaces/Chat.tsx:208,270`, `surfaces/Agents.tsx:89,641`, `surfaces/ProjectSkills.tsx:29`).**
   Chevrons rotate with `transition-transform duration-fast`, but the content bodies snap open/closed. Needs interruptible reveal motion without layout jank.
10. **List insert/remove & row actions snap in/out (`ToolCalls`, `QueueStrip`, `TasksPanel`, sidebar recent chats, `DownloadsTray`).**
    Dynamic items added/removed during live runs appear/disappear instantly. PR 2 should add lightweight mount/exit choreography bounded to newly added items.
11. **Skeleton / loading shimmer parity (`surfaces/Chat.tsx:786`, `shell/StartupMark.tsx:6`, `shell/SetupWizard.tsx:145`, `shell/DeviceApprovalPage.tsx:83`, `components/DownloadsTray.tsx:131`).**
    Plain text `Loading chat...` and bare `animate-pulse` (some without `motion-reduce:animate-none`) should move to unified subtle opacity shimmer tokens respecting reduced motion.
12. **Unify `animate-spin` / `animate-pulse` reduced-motion guards across surfaces.**
    `surfaces/Engine.tsx:435`, `surfaces/Ai.tsx:461,473`, `surfaces/ProjectFiles.tsx:252`, `surfaces/CliProviders.tsx:338,496`, `surfaces/EngineGet.tsx:387`, `surfaces/Workflows.tsx:202`, `shell/AccountsAiPane.tsx:199`, `shell/ProvidersModelsPane.tsx:318`, `surfaces/Assistants.tsx:216` rely solely on the global `0ms` rule instead of `motion-safe:`.

### P2 — Remaining / "Should Not Animate" Cleanup (PR 3+)

13. **Overshoot / overlong logo wake (`prototype.css:116-117`, `tokens.css:76`).**
    `--dur-wake: 640ms` with `scale(1.18)` overshoot is longer and bouncier than the motion system; tone down to a restrained <= 240ms arrival or remove overshoot.
14. **Remove dead `:root:not([data-motion="full"])` selectors (`tokens.css:930`, `prototype.css:197`).**
    `data-motion="full"` is never set anywhere in the app.
15. **Composer `box-shadow` transition (`prototype.css:28`).**
    Transitioning `box-shadow` repaints the full composer box every frame on focus; switch to opacity transition on a pseudo-element or ring token.
16. **Sidebar row & micro hover color transitions (`tokens.css:803,815,828,836,901`, `surfaces/*`).**
    ~50 occurrences of `transition-colors duration-instant` (60ms) / raw `ease` across hover states could be standardized onto `--dur-xs` + `--ease-standard`, while ensuring keyboard-repeat arrow navigation triggers **no** row animation.
17. **Engine flow / layer strip audit (`surfaces/EngineNow.tsx:28`, `surfaces/LayerStrip.tsx:104,170-171`).**
    Already compositor-only and reduced-motion aware; align timings with the unified token set.
