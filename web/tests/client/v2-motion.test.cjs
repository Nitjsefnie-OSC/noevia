'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const WEB = path.resolve(__dirname, '../..');
const V2 = path.join(WEB, 'src/v2');
const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { if (server) await server.close(); });

test('tokens.css defines single-source 120/180/240/320ms scale, faster exits, non-overshoot curves, and animation-duration utilities', () => {
  const css = read('tokens.css');

  // Exact duration scale
  assert.match(css, /--dur-xs:\s*120ms;/);
  assert.match(css, /--dur-sm:\s*180ms;/);
  assert.match(css, /--dur-md:\s*240ms;/);
  assert.match(css, /--dur-lg:\s*320ms;/);

  // Strictly faster exit scale
  assert.match(css, /--dur-exit-xs:\s*80ms;/);
  assert.match(css, /--dur-exit-sm:\s*110ms;/);
  assert.match(css, /--dur-exit-md:\s*140ms;/);
  assert.match(css, /--dur-exit-lg:\s*180ms;/);

  // No duplicate declarations of --dur-fast outside reduced-motion blocks
  const fastMatches = css.match(/^\s*--dur-fast:\s*var\(--dur-xs\);/gm) || [];
  assert.equal(fastMatches.length, 1, 'should define --dur-fast once in base tokens');

  // Required easing curves, all Y control points in [0, 1]
  assert.match(css, /--ease-standard:\s*cubic-bezier\(0\.2,\s*0,\s*0,\s*1\);/);
  assert.match(css, /--ease-emphasized:\s*cubic-bezier\(0\.05,\s*0\.7,\s*0\.1,\s*1\);/);
  assert.match(css, /--ease-exit:\s*cubic-bezier\(0\.3,\s*0,\s*1,\s*1\);/);
  assert.match(css, /--ease-spring:\s*cubic-bezier\(0\.22,\s*1,\s*0\.36,\s*1\);/);

  const beziers = [...css.matchAll(/cubic-bezier\(([^)]+)\)/g)];
  assert.ok(beziers.length >= 4);
  for (const [, raw] of beziers) {
    const [, y1, , y2] = raw.split(',').map((v) => Number(v.trim()));
    assert.ok(y1 >= 0 && y1 <= 1, `cubic-bezier y1 out of [0,1]: ${raw}`);
    assert.ok(y2 >= 0 && y2 <= 1, `cubic-bezier y2 out of [0,1]: ${raw}`);
  }

  // Duration utilities must wire animation-duration as well as transition-duration
  for (const name of ['instant', 'xs', 'sm', 'md', 'lg', 'fast', 'base', 'sheet']) {
    const re = new RegExp(`@utility duration-${name}\\s*\\{[^}]*transition-duration:[^}]*animation-duration:`);
    assert.match(css, re, `duration-${name} must set both transition-duration and animation-duration`);
  }

  // Redundant one-off model-picker-in keyframe removed
  assert.doesNotMatch(css, /@keyframes model-picker-in/);
});

test('all nv-* keyframes animate only compositor properties (opacity, transform, translate, scale)', () => {
  const css = read('tokens.css');
  const blocks = [...css.matchAll(/@keyframes (nv-[\w-]+)\s*\{([\s\S]*?\n\})/g)];
  assert.ok(blocks.length >= 10, `expected >= 10 nv-* keyframes, found ${blocks.length}`);

  const allowed = new Set(['opacity', 'transform', 'translate', 'scale']);
  for (const [, name, body] of blocks) {
    const props = [...body.matchAll(/([a-z-]+)\s*:/g)].map((m) => m[1]);
    assert.ok(props.length > 0, `keyframe ${name} has no declarations`);
    for (const prop of props) {
      assert.ok(allowed.has(prop), `keyframe ${name} animates non-compositor property: ${prop}`);
    }
  }
});

test('reduced-motion rules disable all nv-* animations, caret, press scale, and utility spin/pulse', () => {
  const css = read('tokens.css');

  for (const selector of ['@media (prefers-reduced-motion: reduce)', ':root[data-motion="reduce"]']) {
    const idx = css.indexOf(selector);
    assert.ok(idx !== -1, `missing ${selector}`);
    const slice = css.slice(idx, idx + 2400);
    assert.match(slice, /--dur-fast:\s*0ms/);
    assert.match(slice, /--dur-md:\s*0ms/);
    assert.match(slice, /animation-delay:\s*0ms !important/);
    assert.match(slice, /transition-delay:\s*0ms !important/);
    assert.match(slice, /animation-iteration-count:\s*1 !important/);
    assert.match(slice, /\.nv-caret/);
    assert.match(slice, /display:\s*none !important/);
  }

  assert.match(css, /\.animate-pulse,\s*\.animate-spin,\s*\.animate-engine-flow,\s*\.nv-shimmer,\s*\.nv-shimmer-bar,\s*\.nv-mark-pulse\s*\{\s*animation:\s*none !important;/);
});

test('popover, dropdown, select, tooltip bind Radix trigger transform-origin', () => {
  const css = read('tokens.css');
  assert.match(css, /\.nv-popover\s*\{[^}]*--radix-popover-content-transform-origin/);
  assert.match(css, /\.nv-dropdown\s*\{[^}]*--radix-dropdown-menu-content-transform-origin/);
  assert.match(css, /\.nv-select\s*\{[^}]*--radix-select-content-transform-origin/);
  assert.match(css, /\.nv-tooltip\s*\{[^}]*--radix-tooltip-content-transform-origin/);
});

test('UI primitives and high-impact surfaces use the shared motion foundation', () => {
  assert.match(read('components/ui/dialog.tsx'), /nv-overlay/);
  assert.match(read('components/ui/dialog.tsx'), /nv-dialog/);
  assert.match(read('components/ui/dialog.tsx'), /--nv-origin/);

  assert.match(read('components/ui/alert-dialog.tsx'), /nv-overlay/);
  assert.match(read('components/ui/alert-dialog.tsx'), /nv-dialog/);

  assert.match(read('components/ui/sheet.tsx'), /nv-overlay/);
  assert.match(read('components/ui/sheet.tsx'), /nv-sheet-left/);
  assert.match(read('components/ui/sheet.tsx'), /nv-sheet-right/);

  assert.match(read('components/ui/drawer.tsx'), /nv-overlay/);
  assert.match(read('components/ui/drawer.tsx'), /nv-drawer/);

  assert.match(read('components/ui/popover.tsx'), /nv-popover/);
  assert.match(read('components/ui/dropdown-menu.tsx'), /nv-dropdown/);
  assert.match(read('components/ui/select.tsx'), /nv-select/);
  assert.match(read('components/ui/tooltip.tsx'), /nv-tooltip/);
  assert.match(read('components/ui/button.tsx'), /nv-press/);
  assert.match(read('components/ui/tabs.tsx'), /nv-tab-in/);

  assert.match(read('shell/AppShell.tsx'), /ToastViewport/);
  assert.match(read('shell/AppShell.tsx'), /nv-route-in/);
  assert.match(read('shell/AppShell.tsx'), /nv-toast/);
  assert.match(read('surfaces/ProviderDetail.tsx'), /nv-toast/);

  const chat = read('surfaces/Chat.tsx');
  assert.match(chat, /nv-msg-in/);
  // The answer's text is a part of its own, shared with the Diary; both really use it.
  assert.match(read('components/ReplyProse.tsx'), /nv-streaming-prose/);
  assert.match(chat, /import \{ ReplyProse \} from '\.\.\/components\/ReplyProse';/);
  assert.match(chat, /<ReplyProse text=/);
  assert.match(read('surfaces/DiaryTalk.tsx'), /<ReplyProse text=\{turn\.answer\} live=\{running\}/);
  assert.match(chat, /nv-caret/);
  assert.doesNotMatch(chat, /animate-message-in/);
});

test('lib/motion.ts enforces entry <= 240ms, faster exits, and disables classes under reduced motion', async () => {
  await withDom(server, { hash: '#/chat' }, async (d) => {
    const motion = await d.ssr('/src/v2/lib/motion.ts');

    assert.equal(motion.MOTION_DURATION.xs, 120);
    assert.equal(motion.MOTION_DURATION.sm, 180);
    assert.equal(motion.MOTION_DURATION.md, 240);
    assert.equal(motion.MOTION_DURATION.lg, 320);

    for (const key of ['xs', 'sm', 'md', 'lg']) {
      assert.ok(
        motion.MOTION_EXIT_DURATION[key] < motion.MOTION_DURATION[key],
        `exit ${key} must be faster than entry ${key}`,
      );
    }

    // Default (motion enabled)
    delete d.w.document.documentElement.dataset.motion;
    d.w.matchMedia = () => ({
      matches: false,
      addEventListener() {},
      removeEventListener() {},
      addListener() {},
      removeListener() {},
    });
    assert.equal(motion.prefersReducedMotion(), false);
    assert.equal(motion.motionClass('dialog'), 'nv-dialog');
    assert.equal(motion.motionClass('toast'), 'nv-toast');

    // Settings -> Reduce motion
    d.w.document.documentElement.dataset.motion = 'reduce';
    assert.equal(motion.prefersReducedMotion(), true);
    assert.equal(motion.motionClass('dialog'), '');
    assert.equal(motion.motionClass('messageIn'), '');
    assert.equal(motion.motionClass('caret'), '');

    // OS prefers-reduced-motion: reduce (even without data-motion attribute)
    delete d.w.document.documentElement.dataset.motion;
    d.w.matchMedia = (q) => ({
      matches: q.includes('prefers-reduced-motion: reduce'),
      addEventListener() {},
      removeEventListener() {},
      addListener() {},
      removeListener() {},
    });
    assert.equal(motion.prefersReducedMotion(), true);
    assert.equal(motion.motionClass('popover'), '');
  });
});

test('ToastViewport renders nv-toast items and dismisses immediately under reduced motion', async () => {
  await withDom(server, { hash: '#/chat' }, async (d) => {
    const toastMod = await d.ssr('/src/v2/components/ui/toast.tsx');
    toastMod.clearToasts();

    // Motion enabled: dismiss transitions to data-state="closed" before removal
    delete d.w.document.documentElement.dataset.motion;
    d.w.matchMedia = () => ({
      matches: false,
      addEventListener() {},
      removeEventListener() {},
      addListener() {},
      removeListener() {},
    });

    await d.mount(d.React.createElement(toastMod.ToastViewport));
    await d.act(async () => {
      const id = toastMod.showToast({ message: 'Saved theme preference', tone: 'success', durationMs: 0 });
      assert.ok(id);
    });
    const el = d.q('[data-slot="toast"]');
    assert.ok(el);
    assert.equal(el.getAttribute('data-state'), 'open');
    assert.equal(el.getAttribute('role'), 'status');
    assert.match(el.className, /\bnv-toast\b/);

    await d.act(async () => { toastMod.dismissToast(toastMod.getToasts()[0].id); });
    assert.equal(d.q('[data-slot="toast"]').getAttribute('data-state'), 'closed');

    // Reduced motion: dismiss removes immediately with no exit delay
    await d.act(async () => { toastMod.clearToasts(); });
    d.w.document.documentElement.dataset.motion = 'reduce';
    let dangerId;
    await d.act(async () => {
      dangerId = toastMod.showToast({ message: 'Network unavailable', tone: 'danger', durationMs: 0 });
    });
    assert.equal(d.q('[data-slot="toast"]').getAttribute('role'), 'alert');
    await d.act(async () => { toastMod.dismissToast(dangerId); });
    assert.equal(d.q('[data-slot="toast"]'), null, 'reduced-motion toast should vanish immediately');
  });
});

test('nv-dialog keyframes and reduced-motion rules preserve Tailwind translate centering', () => {
  const css = read('tokens.css');
  for (const name of ['nv-dialog-in', 'nv-dialog-out']) {
    const m = css.match(new RegExp(`@keyframes ${name}\\s*\\{([\\s\\S]*?\\n\\})`));
    assert.ok(m, `missing ${name}`);
    assert.doesNotMatch(m[1], /\btranslate\s*:/, `${name} must use transform: translate3d(...) so Tailwind -translate-x-1/2 -translate-y-1/2 is not overridden`);
    assert.match(m[1], /transform:\s*translate3d/);
  }
  assert.doesNotMatch(css, /\.nv-dialog[\s\S]{0,400}translate:\s*none/);
});

test('nv-drawer overrides Vaul slideFromBottom specificity while keeping reduced-motion disablement', () => {
  const css = read('tokens.css');
  assert.match(css, /\[data-slot="drawer-content"\]\[data-vaul-drawer\]\[data-vaul-snap-points="false"\]\[data-vaul-drawer-direction="bottom"\]\.nv-drawer\[data-state="open"\]/);
  assert.match(css, /\[data-slot="drawer-content"\]\[data-vaul-drawer\]\[data-vaul-snap-points="false"\]\[data-vaul-drawer-direction="bottom"\]\.nv-drawer\[data-state="closed"\]/);
});

test('T2 MED #1/#2/#4 & LOW #5: ToastViewport avoids mobile overflow, clears tabbar safe area, omits nested aria-live, and portals above overlays', async () => {
  const css = read('tokens.css');
  assert.match(css, /--z-toast:\s*60;/);
  assert.match(css, /@utility z-toast\s*\{\s*z-index:\s*var\(--z-toast\);\s*\}/);
  assert.match(css, /@utility bottom-tabbar-safe\s*\{[^}]*env\(safe-area-inset-bottom,\s*0px\)/);

  await withDom(server, { hash: '#/chat' }, async (d) => {
    const toastMod = await d.ssr('/src/v2/components/ui/toast.tsx');
    await d.act(async () => { toastMod.clearToasts(); });
    await d.mount(d.React.createElement(toastMod.ToastViewport));
    await d.act(async () => {
      toastMod.showToast({ message: 'Synced safely', tone: 'success', durationMs: 0 });
    });

    const vp = d.q('[data-slot="toast-viewport"]');
    assert.ok(vp, 'toast viewport mounted');
    assert.equal(vp.parentElement, d.w.document.body, 'ToastViewport portals into document.body above Radix dialogs');
    assert.equal(vp.getAttribute('aria-live'), null, 'no redundant nested aria-live on viewport wrapper');
    assert.equal(vp.getAttribute('aria-relevant'), null, 'no aria-relevant removals announcement');
    assert.match(vp.className, /\bz-toast\b/);
    assert.match(vp.className, /\bmax-md:w-auto\b/);
    assert.match(vp.className, /\bmax-md:bottom-tabbar-safe\b/);
    assert.doesNotMatch(vp.className, /\bmax-md:bottom-tabbar\b(?!-safe)/);

    await d.act(async () => { toastMod.clearToasts(); });
  });
});

test('T2 LOW #6: MAX_TOASTS eviction clears timers for evicted toasts', async () => {
  await withDom(server, { hash: '#/chat' }, async (d) => {
    const toastMod = await d.ssr('/src/v2/components/ui/toast.tsx');
    await d.act(async () => { toastMod.clearToasts(); });
    assert.equal(toastMod.getActiveToastTimerCount(), 0);

    await d.act(async () => {
      for (let i = 1; i <= 6; i++) {
        toastMod.showToast({ message: `Toast ${i}`, durationMs: 60_000 });
      }
    });
    assert.equal(toastMod.getToasts().length, 4, 'capped at MAX_TOASTS=4');
    assert.equal(toastMod.getActiveToastTimerCount(), 4, 'evicted toast timers must be cleared immediately');
    assert.deepEqual(
      toastMod.getToasts().map((t) => t.message),
      ['Toast 3', 'Toast 4', 'Toast 5', 'Toast 6'],
    );

    await d.act(async () => { toastMod.clearToasts(); });
    assert.equal(toastMod.getActiveToastTimerCount(), 0);
  });
});

test('T2 MED #3 & NIT #9: streaming caret selector is strictly scoped to final trailing leaf block (no multi-list match, no dead fallback)', () => {
  const css = read('tokens.css');
  assert.doesNotMatch(css, /\.nv-streaming-prose :is\(p, li\):last-child::after/);
  assert.doesNotMatch(css, /data-caret-fallback/);
  assert.match(css, /\.nv-streaming-prose \.markdown-preview > p:last-child::after/);
  assert.match(css, /\.nv-streaming-prose \.markdown-preview > :is\(ul, ol\):last-child > li:last-child:not\(:has\(> :is\(ul, ol\)\)\)::after/);
});

test('T2 LOW #7: enter/open animations on dialogs, routes, tabs, popovers, toasts, and messages use backwards fill-mode', () => {
  const css = read('tokens.css');
  for (const re of [
    /\.nv-dialog\[data-state="open"\]\s*\{[^}]*backwards;/,
    /\.nv-route-in\s*\{[^}]*backwards;/,
    /\.nv-tab-in\[data-state="active"\]\s*\{[^}]*backwards;/,
    /\.nv-toast\s*\{[^}]*backwards;/,
    /\.nv-msg-in\s*\{[^}]*backwards;/,
    /:is\(\.nv-popover, \.nv-dropdown, \.nv-select\)\[data-state="open"\]\s*\{[^}]*backwards;/,
  ]) {
    assert.match(css, re, `expected backwards fill-mode for ${re}`);
  }
});

test('T2 LOW #8 (PR 2): Chat.tsx updates arrivedIds inside useLayoutEffect without mutating refs during render', () => {
  const chat = read('surfaces/Chat.tsx');
  assert.doesNotMatch(chat, /arrivedState\.current/);
  assert.match(chat, /const \[arrivedIds, setArrivedIds\] = useState<ReadonlySet<string>>/);
  assert.match(chat, /useLayoutEffect\(\(\) => \{[\s\S]*?arrivedTracker\.current[\s\S]*?\}, \[chatId, chat\.loading, messages\]\);/);
});

test('PR 2: progress, ContextMeter, and Rail eliminate transition-width and use GPU scaleX / compositor settle', async () => {
  const css = read('tokens.css');
  assert.doesNotMatch(css, /@utility transition-width/);

  const progress = read('components/ui/progress.tsx');
  assert.doesNotMatch(progress, /transition-width/);
  assert.match(progress, /origin-left/);
  assert.match(progress, /transition-transform/);
  assert.match(progress, /scaleX\(/);

  const meter = read('components/ContextMeter.tsx');
  assert.doesNotMatch(meter, /transition-width/);
  assert.match(meter, /origin-left/);
  assert.match(meter, /transition-transform/);
  assert.match(meter, /scaleX\(/);

  const rail = read('shell/Rail.tsx');
  assert.doesNotMatch(rail, /transition-width/);

  // The second menu: only transform and opacity move, for the 420ms and on the curve of the owner's sketch, the same in the styles and in the page's glide.
  const slim = read('shell/slim-menu.css');
  const moving = [...slim.matchAll(/\.second-menu[^{]*\{[^}]*?transition:([^;}]*)/g)].map((m) => m[1]);
  assert.ok(moving.length >= 3);
  for (const m of moving) assert.doesNotMatch(m, /width|left|right|margin|inset|all\b/, m);
  const motion = await server.ssrLoadModule('/src/v2/lib/motion.ts');
  assert.equal(motion.MOTION_MENU_MS, 420);
  assert.match(read('tokens.css'), /--dur-menu: 420ms/);
  assert.ok(read('tokens.css').includes(`--ease-menu: ${motion.MOTION_EASE_MENU}`));
  assert.equal((read('tokens.css').match(/--dur-menu: 0ms/g) || []).length, 2, 'instant with either reduced-motion setting');

  // Verify Progress renders clamped scaleX transform inline
  await withDom(server, { hash: '#/chat' }, async (d) => {
    const mod = await d.ssr('/src/v2/components/ui/progress.tsx');
    await d.mount(d.React.createElement(mod.Progress, { value: 42, 'aria-label': 'Test progress' }));
    const ind = d.q('[data-slot="progress-indicator"]');
    assert.ok(ind, 'progress indicator mounted');
    assert.equal(ind.style.transform, 'scaleX(0.42)');
    assert.equal(ind.style.width, '', 'indicator must not animate layout width');

    await d.mount(d.React.createElement(mod.Progress, { value: 150, 'aria-label': 'Clamped' }));
    assert.equal(d.q('[data-slot="progress-indicator"]').style.transform, 'scaleX(1)');
    assert.equal(d.q('[data-slot="progress"]').getAttribute('aria-valuenow'), '100');
    assert.equal(d.q('[data-slot="progress"]').getAttribute('aria-valuemax'), '100');

    await d.mount(d.React.createElement(mod.Progress, { value: -10, 'aria-label': 'Negative' }));
    assert.equal(d.q('[data-slot="progress-indicator"]').style.transform, 'scaleX(0)');
    assert.equal(d.q('[data-slot="progress"]').getAttribute('aria-valuenow'), '0');

    await d.mount(d.React.createElement(mod.Progress, { value: Number.NaN, 'aria-label': 'NaN' }));
    assert.equal(d.q('[data-slot="progress-indicator"]').style.transform, 'scaleX(0)');
    assert.equal(d.q('[data-slot="progress"]').getAttribute('aria-valuenow'), null);

    await d.mount(d.React.createElement(mod.Progress, { value: undefined, 'aria-label': 'Undefined' }));
    assert.equal(d.q('[data-slot="progress-indicator"]').style.transform, 'scaleX(0)');
    assert.equal(d.q('[data-slot="progress"]').getAttribute('aria-valuenow'), null);

    await d.mount(d.React.createElement(mod.Progress, { value: 50, max: 200, 'aria-label': 'Custom max' }));
    assert.equal(d.q('[data-slot="progress-indicator"]').style.transform, 'scaleX(0.25)');
    assert.equal(d.q('[data-slot="progress"]').getAttribute('aria-valuenow'), '50');
    assert.equal(d.q('[data-slot="progress"]').getAttribute('aria-valuemax'), '200');

    await d.mount(d.React.createElement(mod.Progress, { value: 35, max: 0, 'aria-label': 'Zero max fallback' }));
    assert.equal(d.q('[data-slot="progress-indicator"]').style.transform, 'scaleX(0.35)');

    await d.mount(d.React.createElement(mod.Progress, { value: 25, max: -5, 'aria-label': 'Negative max fallback' }));
    assert.equal(d.q('[data-slot="progress-indicator"]').style.transform, 'scaleX(0.25)');
  });
});

test('PR 2: collapsible disclosures animate with nv-collapsible-content, synced chevrons, and reduced-motion disablement', () => {
  const css = read('tokens.css');
  assert.match(css, /\.nv-collapsible-content\[data-state="open"\]\s*\{[^}]*nv-collapsible-in[^}]*backwards;/);
  assert.match(css, /\.nv-collapsible-content\[data-state="closed"\]\s*\{[^}]*nv-collapsible-out[^}]*var\(--dur-exit-xs\)/);

  const coll = read('components/ui/collapsible.tsx');
  assert.match(coll, /nv-collapsible-content/);
  assert.match(coll, /data-slot="collapsible-content"/);

  for (const rel of ['surfaces/Chat.tsx', 'surfaces/Agents.tsx', 'surfaces/ProjectSkills.tsx', 'surfaces/TasksPanel.tsx', 'components/DownloadsTray.tsx']) {
    const src = read(rel);
    assert.match(src, /transition-transform duration-sm ease-standard motion-reduce:transition-none/, `${rel} should sync collapsible chevron transition`);
  }

  for (const selector of ['@media (prefers-reduced-motion: reduce)', ':root[data-motion="reduce"]']) {
    const idx = css.indexOf(selector);
    assert.ok(idx !== -1);
    const slice = css.slice(idx, idx + 2200);
    assert.match(slice, /\.nv-collapsible-content/);
    assert.match(slice, /\.nv-list-item/);
    assert.match(slice, /\.nv-shimmer/);
    assert.match(slice, /\.nv-shimmer-bar/);
    assert.match(slice, /\.nv-mark-pulse/);
  }
});

test('PR 2: list choreography uses bounded stagger and shared nv-list-item without stuck opacity', async () => {
  const css = read('tokens.css');
  assert.match(css, /\.nv-list-item\s*\{[^}]*nv-list-in[^}]*backwards;/);
  assert.match(css, /animation-delay:\s*calc\(var\(--nv-stagger,\s*0\)\s*\*\s*18ms\);/);

  for (const rel of ['surfaces/Chat.tsx', 'components/QueueStrip.tsx', 'surfaces/TasksPanel.tsx', 'components/DownloadsTray.tsx', 'shell/Rail.tsx']) {
    assert.match(read(rel), /nv-list-item/, `${rel} should use nv-list-item`);
  }

  await withDom(server, { hash: '#/chat' }, async (d) => {
    const motion = await d.ssr('/src/v2/lib/motion.ts');
    assert.equal(motion.MOTION_CLASSES.collapsible, 'nv-collapsible-content');
    assert.equal(motion.MOTION_CLASSES.listItem, 'nv-list-item');
    assert.equal(motion.MOTION_CLASSES.shimmer, 'nv-shimmer');
    assert.equal(motion.MOTION_CLASSES.shimmerBar, 'nv-shimmer-bar');
    assert.equal(motion.MOTION_CLASSES.markPulse, 'nv-mark-pulse');
    assert.equal(motion.MOTION_CLASSES.railSettle, 'nv-rail-settle');
    assert.equal(motion.staggerStyle(0), undefined);
    assert.deepEqual(motion.staggerStyle(2), { '--nv-stagger': 2 });
    assert.deepEqual(motion.staggerStyle(99), { '--nv-stagger': 4 });
  });
});

test('PR 2: unified loading shimmers and explicit motion-safe guards on all animate-spin/pulse usages', () => {
  const css = read('tokens.css');
  assert.match(css, /\.nv-shimmer\s*\{[^}]*animation:\s*nv-shimmer/);
  assert.match(css, /\.nv-shimmer-bar\s*\{[^}]*animation:\s*nv-shimmer-bar/);
  assert.match(css, /\.nv-mark-pulse\s*\{[^}]*animation:\s*nv-shimmer/);

  assert.match(read('surfaces/Chat.tsx'), /data-chat-loading[\s\S]*?nv-shimmer/);
  for (const rel of ['shell/StartupMark.tsx', 'shell/SetupWizard.tsx', 'shell/DeviceApprovalPage.tsx']) {
    const src = read(rel);
    assert.match(src, /\bnv-mark-pulse\b/, `${rel} should use nv-mark-pulse`);
    assert.doesNotMatch(src, /motion-safe:nv-mark-pulse/, `${rel} must not use motion-safe: on plain CSS class nv-mark-pulse (dropped by Tailwind v4)`);
  }
  assert.match(read('components/DownloadsTray.tsx'), /nv-shimmer-bar/);

  // Every animate-spin / animate-pulse class in web/src/v2 must be prefixed with motion-safe:
  const bare = [];
  function walk(dir) {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (/\.(tsx?|jsx?)$/.test(entry.name)) {
        const src = fs.readFileSync(full, 'utf8');
        for (const m of src.matchAll(/(?<!motion-safe:)\banimate-(?:spin|pulse|bounce|ping)\b/g)) {
          const line = src.slice(0, m.index).split('\n').length;
          bare.push(`${path.relative(V2, full)}:${line} (${m[0]})`);
        }
      }
    }
  }
  walk(V2);
  assert.deepEqual(bare, [], `found unguarded animate-* utilities: ${bare.join(', ')}`);
});

test('PR 2: mark-wake removes overshoot and nv-sheet open rules use backwards fill-mode', () => {
  const proto = read('prototype.css');
  assert.doesNotMatch(proto, /scale\(1\.18\)/);
  assert.match(proto, /animation:\s*mark-wake var\(--dur-md\) var\(--ease-emphasized\) backwards/);
  assert.match(proto, /@keyframes mark-wake\s*\{\s*from\s*\{\s*opacity:\s*0;\s*transform:\s*scale\(0\.88\)\s*\}\s*to\s*\{\s*opacity:\s*1;\s*transform:\s*scale\(1\)\s*\}\s*\}/);

  const css = read('tokens.css');
  assert.match(css, /\.nv-sheet-left\[data-state="open"\]\s*\{[^}]*backwards;/);
  assert.match(css, /\.nv-sheet-right\[data-state="open"\]\s*\{[^}]*backwards;/);
});

test('PR 2 r2: Rail clears newChatIds after nv-list-in while keeping seenChatIds', () => {
  const rail = read('shell/Rail.tsx');
  assert.match(rail, /const clearNewChatId = useCallback/);
  assert.match(rail, /e\.animationName === 'nv-list-in'\) clearNewChatId\(c\.id\)/);
  assert.match(rail, /window\.setTimeout\(\(\) => clearNewChatId\(id\), MOTION_DURATION\.sm \+ 80\)/);
});

test('PR 2 r2: TasksPanel avoids double enter animation inside CollapsibleContent, Chat loading avoids duplicate aria-label, ContextMeter guards NaN', () => {
  const tasks = read('surfaces/TasksPanel.tsx');
  const falseCount = (tasks.match(/animate=\{false\}/g) || []).length;
  assert.equal(falseCount, 2, 'resolved and archived TaskRow inside CollapsibleContent must pass animate={false}');

  const chat = read('surfaces/Chat.tsx');
  assert.match(chat, /<div role="status" data-chat-loading/);
  assert.doesNotMatch(chat, /role="status" aria-label=\{t\('chat\.loadingChat'\)\} data-chat-loading/);
  assert.match(chat, /<span className="sr-only">\{t\('chat\.loadingChat'\)\}<\/span>/);

  const meter = read('components/ContextMeter.tsx');
  assert.match(meter, /Number\.isFinite\(view\.percent\)/);

  const tray = read('components/DownloadsTray.tsx');
  assert.match(tray, /staggerStyle\(shownJobs\.length \+ i\)/);
});
