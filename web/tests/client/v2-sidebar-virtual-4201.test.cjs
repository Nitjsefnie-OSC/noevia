'use strict';
// #4201: Sidebar All chats virtualization — bounded DOM with 1,300 synthetic chats,
// keyboard navigation (ArrowDown/ArrowUp/Home/End), scroll-to-active, scroll preservation,
// search/filter, small-list compatibility, and mobile .phone-menu-scroll drawer support.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function makeSyntheticChats(pinnedCount = 5, recentCount = 1295) {
  const now = Date.now();
  const out = [];
  for (let i = 1; i <= pinnedCount; i++) {
    const num = String(i).padStart(2, '0');
    out.push({ id: `pin-${num}`, title: `Pinned synthetic chat ${num}`, pinned: true, archived: false, updatedAt: now - i * 60_000, createdAt: now - i * 120_000 });
  }
  for (let i = 1; i <= recentCount; i++) {
    const num = String(i).padStart(4, '0');
    out.push({ id: `syn-${num}`, title: `Synthetic chat ${num}`, pinned: false, archived: false, updatedAt: now - (i + 10) * 60_000, createdAt: now - (i + 20) * 60_000 });
  }
  return out;
}

function world(chats) {
  return {
    handler: (rel) => {
      if (rel === '/api/features') return { flags: {} };
      if (rel === '/api/workspace') return { projects: [{ id: 'p1', name: 'Synthetic project', archived: false, files: [], chats: [], createdAt: 1, updatedAt: 1 }], freeChats: chats };
      if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
      return {};
    },
  };
}

async function mountSidebar(d, { scrollerClass = 'side-scroll', height = 480 } = {}) {
  (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
  const { RailList } = await d.ssr('/src/v2/shell/Rail.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const h = d.React.createElement;
  await d.mount(
    h(TooltipProvider, null,
      h(WorkspaceProvider, null,
        h('div', { className: scrollerClass, style: { height: `${height}px`, overflowY: 'auto' } },
          h(RailList, {
            mode: 'chat',
            surface: 'chat',
            collapsed: false,
            rail: [{ id: 'recents', visible: true }],
            agentNav: { health: { noevia: true, hermes: false, n8n: false } },
          }),
        ),
      ),
    ),
  );
  const scroller = d.q(`.${scrollerClass}`);
  Object.defineProperty(scroller, 'clientHeight', { value: height, configurable: true });
  await d.act(async () => { scroller.dispatchEvent(new d.w.Event('scroll')); });
  await d.settle(220);
  return scroller;
}

test('#4201 pure windowing math bounds slices, preserves visible scroll, and computes keyboard targets', async () => {
  await withDom(server, { hash: '#/chat', handler: world([]).handler }, async (d) => {
    const lib = await d.ssr('/src/v2/lib/virtual-chat-list.ts');

    // Top of 1,295-row list on 480px viewport @ 32px rows -> 15 visible + 8 overscan = 23 rows
    const top = lib.computeVirtualWindow({ totalCount: 1295, rowHeight: 32, scrollTop: 0, listTop: 180, viewportHeight: 480, overscan: 8 });
    assert.equal(top.start, 0);
    assert.ok(top.end > 0 && top.end <= 30, `top slice bounded: ${top.end}`);
    assert.equal(top.topPad, 0);
    assert.equal(top.totalHeight, 1295 * 32);

    // Mid-scroll slice stays bounded
    const mid = lib.computeVirtualWindow({ totalCount: 1295, rowHeight: 32, scrollTop: 20_000, listTop: 180, viewportHeight: 480, overscan: 8 });
    assert.ok(mid.start > 500 && mid.end < 700, `mid slice around row 620 (got ${mid.start}..${mid.end})`);
    assert.ok(mid.end - mid.start <= 40, `mid slice count bounded: ${mid.end - mid.start}`);

    // Below-the-fold mobile drawer (list starts at 550px, viewport 220px, scrollTop 0): keeps edge rows mounted
    const below = lib.computeVirtualWindow({ totalCount: 1295, rowHeight: 44, scrollTop: 0, listTop: 550, viewportHeight: 220, overscan: 8 });
    assert.equal(below.start, 0);
    assert.equal(below.end, 8);

    // Scroll target returns null when row is already fully visible (preserves scroll position)
    const alreadyVis = lib.computeScrollTargetForIndex({ index: 10, totalCount: 1295, rowHeight: 32, scrollTop: 200, listTop: 0, viewportHeight: 480, align: 'nearest', stickyTopOffset: 28 });
    assert.equal(alreadyVis, null);

    // Center scroll target for deep chat (#800)
    const deepTarget = lib.computeScrollTargetForIndex({ index: 799, totalCount: 1295, rowHeight: 32, scrollTop: 0, listTop: 180, viewportHeight: 480, align: 'center', stickyTopOffset: 28 });
    assert.ok(deepTarget !== null && deepTarget > 25_000, `deep target scrolls to row 799 (got ${deepTarget})`);

    // Keyboard navigation indices
    assert.equal(lib.nextVirtualFocusIndex({ key: 'ArrowDown', currentIndex: 0, totalCount: 1295 }), 1);
    assert.equal(lib.nextVirtualFocusIndex({ key: 'ArrowUp', currentIndex: 0, totalCount: 1295 }), 0);
    assert.equal(lib.nextVirtualFocusIndex({ key: 'End', currentIndex: 5, totalCount: 1295 }), 1294);
    assert.equal(lib.nextVirtualFocusIndex({ key: 'Home', currentIndex: 900, totalCount: 1295 }), 0);
    assert.equal(lib.nextVirtualFocusIndex({ key: 'Enter', currentIndex: 5, totalCount: 1295 }), null);
  });
});

test('#4201 small list (<40 rows) stays unvirtualized for direct-child compatibility', async () => {
  const small = makeSyntheticChats(2, 6);
  await withDom(server, { hash: '#/chat', handler: world(small).handler }, async (d) => {
    await mountSidebar(d);
    assert.equal(d.q('[data-virtual-chat-list]'), null, 'small list does not wrap in virtual container');
    const directRows = d.qa('section[aria-label="All chats"] > div.group');
    assert.equal(directRows.length, 8, 'all 8 small-list chats render as direct children');
  });
});

test('#4201 1,300 synthetic chats stay bounded <=80 DOM links across scroll, keyboard nav, and deep-link navigation', async () => {
  const chats = makeSyntheticChats(5, 1295);
  await withDom(server, { hash: '#/chat', handler: world(chats).handler }, async (d) => {
    const scroller = await mountSidebar(d, { scrollerClass: 'side-scroll', height: 480 });
    const list = d.q('[data-virtual-chat-list][role="list"]');
    assert.ok(list, 'virtual list container renders with role=list');

    const initialLinks = d.qa('section[aria-label="All chats"] a[href^="#/chat/"]');
    assert.ok(initialLinks.length > 5 && initialLinks.length <= 80, `bounded initial links: ${initialLinks.length}`);

    const firstItem = list.querySelector('[role="listitem"]');
    assert.equal(firstItem?.getAttribute('aria-setsize'), '1295', 'aria-setsize reflects full recent count');
    assert.equal(firstItem?.getAttribute('aria-posinset'), '1', 'aria-posinset starts at 1');

    // Scroll to middle -> window shifts and remains bounded
    scroller.scrollTop = 20_000;
    await d.act(async () => { scroller.dispatchEvent(new d.w.Event('scroll')); });
    await d.settle(120);
    const midLinks = d.qa('section[aria-label="All chats"] a[href^="#/chat/"]');
    assert.ok(midLinks.length > 5 && midLinks.length <= 80, `bounded mid-scroll links: ${midLinks.length}`);
    const midFirstPos = Number(list.querySelector('[role="listitem"]')?.getAttribute('aria-posinset') || '0');
    assert.ok(midFirstPos > 400, `mid-scroll posinset shifted (got ${midFirstPos})`);

    // Return to top and exercise keyboard nav: ArrowDown -> End -> Home
    scroller.scrollTop = 0;
    await d.act(async () => { scroller.dispatchEvent(new d.w.Event('scroll')); });
    await d.settle(120);
    const firstLink = list.querySelector('[data-chat-row="syn-0001"] a');
    assert.ok(firstLink, 'syn-0001 mounted at top');
    firstLink.focus();
    await d.act(async () => {
      firstLink.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }));
    });
    await d.settle(80);
    assert.equal(d.w.document.activeElement?.closest('[data-chat-row]')?.getAttribute('data-chat-row'), 'syn-0002', 'ArrowDown moves focus to syn-0002');

    await d.act(async () => {
      d.w.document.activeElement.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'End', bubbles: true, cancelable: true }));
    });
    await d.settle(120);
    assert.equal(d.w.document.activeElement?.closest('[data-chat-row]')?.getAttribute('data-chat-row'), 'syn-1295', 'End jumps to and focuses syn-1295');

    await d.act(async () => {
      d.w.document.activeElement.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Home', bubbles: true, cancelable: true }));
    });
    await d.settle(120);
    assert.equal(d.w.document.activeElement?.closest('[data-chat-row]')?.getAttribute('data-chat-row'), 'syn-0001', 'Home jumps back to syn-0001');

    // Deep-link navigation to chat #800 scrolls sidebar into view and marks aria-current=page
    await d.act(async () => {
      d.w.location.hash = '#/chat/syn-0800';
      d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange'));
    });
    await d.settle(160);
    const active800 = list.querySelector('[data-chat-row="syn-0800"] a[aria-current="page"]');
    assert.ok(active800, 'deep-link syn-0800 scrolls into mounted window with aria-current=page');
    assert.ok(scroller.scrollTop > 20_000, `scroller moved near syn-0800 (scrollTop=${scroller.scrollTop})`);

    // Clicking an already-visible neighbor preserves scrollTop
    const beforeClickScroll = scroller.scrollTop;
    const neighbor = list.querySelector('[data-chat-row="syn-0799"] a');
    assert.ok(neighbor, 'neighbor syn-0799 is mounted');
    await d.act(async () => {
      d.w.location.hash = '#/chat/syn-0799';
      d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange'));
    });
    await d.settle(120);
    assert.equal(scroller.scrollTop, beforeClickScroll, 'navigating to an already-visible row preserves scroll position');
  });
});

test('#4201 mobile More drawer (.phone-menu-scroll) virtualizes 1,300 synthetic chats cleanly', async () => {
  const chats = makeSyntheticChats(5, 1295);
  await withDom(server, { hash: '#/chat', handler: world(chats).handler }, async (d) => {
    await mountSidebar(d, { scrollerClass: 'phone-menu-scroll', height: 640 });
    const list = d.q('[data-virtual-chat-list][role="list"]');
    assert.ok(list, 'virtual list activates inside mobile .phone-menu-scroll');
    const links = d.qa('section[aria-label="All chats"] a[href^="#/chat/"]');
    assert.ok(links.length > 5 && links.length <= 80, `mobile drawer links bounded: ${links.length}`);
  });
});

test('#4201 toggling active filter resets scroll to top cleanly on virtualized list', async () => {
  const chats = makeSyntheticChats(5, 1295);
  await withDom(server, { hash: '#/chat', handler: world(chats).handler }, async (d) => {
    const scroller = await mountSidebar(d, { scrollerClass: 'side-scroll', height: 480 });
    await d.act(async () => { scroller.scrollTop = 18_000; scroller.dispatchEvent(new d.w.Event('scroll')); });
    await d.settle(100);
    assert.ok(scroller.scrollTop >= 18_000, 'scrolled down before filter');
    const filterBtn = d.q('section[aria-label="All chats"] button[aria-pressed]');
    assert.ok(filterBtn, 'active filter toggle button present');
    await d.click(filterBtn);
    await d.settle(120);
    assert.equal(scroller.scrollTop, 0, 'filter toggle resets scrollTop to 0');
    const links = d.qa('section[aria-label="All chats"] a[href^="#/chat/"]');
    assert.ok(links.length > 0 && links.length <= 80, `filtered links stay bounded (${links.length})`);
  });
});
