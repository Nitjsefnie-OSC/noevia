'use strict';
// Shared by the project-tab tests (Research, Browser, Skills, Code): one project page in jsdom (through Vite SSR) with an in-memory server behind
// the fetch stub. jsdom is not a real browser: layout, focus rings and real network timing are not covered.
const { withDom, json } = require('./v2-dom-harness.cjs');

const PROJECT = { id: 'p1', name: 'Kitchen', goal: 'Meal plans', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 };

/** Renders the project page (`#/projects/p1[/tab]`) for `role`. `routes(rel, method, body, requests)` answers the project-tab routes; the workspace and
 *  the feature switches are answered here. Returns what the test body returns. */
async function openProject(server, { role = 'admin', flags = {}, tab = '', project = {}, routes = () => undefined, shorten = true } = {}, fn) {
  const world = { project: { ...PROJECT, ...project }, flags };
  const handler = (rel, method, body, requests) => {
    if (rel === '/api/features') return { flags: world.flags };
    if (rel === '/api/workspace') return { projects: [world.project], freeChats: [] };
    const own = routes(rel, method, body, requests, world);
    if (own !== undefined) return own;
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    return undefined;
  };
  return withDom(server, { role, hash: `#/projects/p1${tab ? `/${tab}` : ''}`, handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
    if (shorten) { const { POLL } = await d.ssr('/src/v2/lib/poll.ts'); Object.assign(POLL, { baseMs: 25, fastMs: 20, maxMs: 60 }); }
    const { ProjectsSurface } = await d.ssr('/src/v2/surfaces/Projects.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ProjectsSurface)));
    await d.settle(250);
    const press = (el) => d.act(async () => { el.dispatchEvent(new d.w.MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0 })); el.dispatchEvent(new d.w.MouseEvent('mouseup', { bubbles: true, button: 0 })); el.dispatchEvent(new d.w.MouseEvent('click', { bubbles: true })); });
    const tabs = () => d.qa('[role="tab"]').map((t) => t.textContent.trim());
    const openTab = async (name) => { await press(d.qa('[role="tab"]').find((t) => t.textContent.trim() === name)); await d.settle(150); };
    const button = (label) => d.qa('button').find((b) => b.textContent.trim() === label);
    const dialogButton = (label) => d.qa('[role="alertdialog"] button, [role="dialog"] button').find((b) => b.textContent.trim() === label);
    return fn({ ...d, world, press, tabs, openTab, button, dialogButton });
  });
}
/** jsdom has no layout: everything observed is in view at once, unless the test holds its end back (`inView` false, then `reveal()`).
 *  No act() of its own in the timer: one that nobody awaits overlaps the test's, and from then on React draws nothing. */
function standInView(d, inView = true) {
  const watching = new Set();
  if (!inView) d.w.endAt = 5000;
  const before = globalThis.IntersectionObserver;
  globalThis.IntersectionObserver = class { constructor(cb) { this.cb = cb; } observe(el) { this.el = el; watching.add(this); setTimeout(() => { if (watching.has(this)) this.cb([{ isIntersecting: inView || el.hasAttribute('data-request-start'), target: el }]); }, 0); } unobserve() {} disconnect() { watching.delete(this); } };
  const reveal = () => d.act(async () => { d.w.endAt = 400; for (const o of [...watching]) if (o.el.hasAttribute('data-action-end')) o.cb([{ isIntersecting: true, target: o.el }]); });
  return { reveal, restore: () => { globalThis.IntersectionObserver = before; } };
}
/** The Code tab (`#/code/p1[/task]`) for `role`, over the same kind of in-memory server. `folder` is the one used last (of the fixture's two; empty: none yet).
 *  `button` finds a button by its words or by its name: the box's Start and Stop are pictures. */
async function openCode(server, { role = 'admin', flags = {}, task = '', routes = () => undefined, folder = 'api', inView = true, seed = () => undefined, hash, projects = [PROJECT] } = {}, fn) {
  const world = { flags };
  const handler = (rel, method, body, requests) => {
    if (rel === '/api/features') return { flags: world.flags };
    if (rel === '/api/workspace') return { projects, freeChats: [] };
    const own = routes(rel, method, body, requests, world);
    if (own !== undefined) return own;
    if (rel === '/api/diary/hermes-bridge/novie-switch') return json({ error: 'not_found' }, 404);
    return undefined;
  };
  return withDom(server, { role, hash: hash ?? `#/code/p1${task ? `/${task}` : ''}`, handler }, async (d) => {
    for (const k of Object.keys({ ...d.w.localStorage })) if (/codeChoices|codeFolder|codeDraftTaken|codeSent|codeTaskFolders|codeProject|chat-drafts/.test(k)) d.w.localStorage.removeItem(k);
    if (folder) { const { writePref } = await d.ssr('/src/v2/lib/persist.ts'); writePref('codeFolder.u1', folder); }
    seed(d);
    (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
    const { POLL } = await d.ssr('/src/v2/lib/poll.ts'); Object.assign(POLL, { baseMs: 25, fastMs: 20, maxMs: 60 });
    const { ARM } = await d.ssr('/src/v2/lib/answer-guard.ts'); ARM.ms = 0;
    const { reveal, restore } = standInView(d, inView);
    const { CodeSurface } = await d.ssr('/src/v2/surfaces/Code.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(CodeSurface)));
    await d.settle(250);
    const button = (label) => d.qa('button').find((b) => b.textContent.trim() === label || b.getAttribute('aria-label') === label);
    const dialogButton = (label) => d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === label);
    /** What stands behind a word of the page: `open('may')`, `open('folder')`, `open('assistant')`. `press` presses one line in it by its name, `lines` reads them. */
    const sheet = () => d.q('[data-choice-sheet]');
    const TRIGGER = { may: '[data-code-may]', folder: '[data-code-folder-choice]', assistant: '[data-code-assistant]' };
    const open = async (which) => { if (!sheet()) { await d.click(d.q(TRIGGER[which])); await d.waitFor(sheet, { what: `what is behind ${which}` }); await d.settle(30); } };
    const shut = async (which) => { if (sheet()) { await d.click(d.q(TRIGGER[which])); await d.waitFor(() => !sheet(), { what: 'it to close' }); } };
    const press = async (name) => { await d.click([...sheet().querySelectorAll('button')].find((b) => b.querySelector('span')?.textContent === name)); await d.settle(40); };
    const lines = (of = '') => [...sheet().querySelectorAll(`button${of}`)].map((b) => [...b.querySelectorAll('span')].map((x) => x.textContent));
    const goTo = async (to) => { await d.act(async () => { d.w.location.hash = to; d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange')); }); await d.settle(200); };
    /** The question in the box's place: its words and its answers. */
    const question = () => { const q = d.q('[data-question]'); return q && { el: q, title: q.querySelector('p').textContent, detail: q.querySelectorAll('p')[1]?.textContent ?? '', answers: [...q.querySelectorAll('button')].map((b) => b.textContent) }; };
    try { return await fn({ ...d, world, button, dialogButton, goTo, question, reveal, open, shut, press, lines }); } finally { restore(); }
  });
}
const count = (requests, re, method) => requests.filter((r) => re.test(r.url) && (!method || r.method === method)).length;

module.exports = { openProject, openCode, standInView, count, json, PROJECT };
