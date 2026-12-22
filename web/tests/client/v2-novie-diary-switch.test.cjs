'use strict';
// Settings > Account: "Novie can use the Diary" (/api/diary/hermes-bridge/novie-switch). jsdom through Vite SSR with a fetch stub that
// records every request (no layout). Synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const BASE = '/api/diary/hermes-bridge/novie-switch';
const A = { id: 'a'.repeat(32), label: 'novie' }, B = { id: 'b'.repeat(32), label: 'other' };
function world(over = {}) {
  const st = { available: true, unavailableReason: null, enabled: false, state: 'off', candidateTokens: [A], ...over };
  const ctl = { getStatus: 200, fail: null };
  const handler = (rel, method, body) => {
    if (!rel.startsWith(BASE)) return undefined;
    if (method === 'GET') return ctl.getStatus === 200 ? { ...st } : json({ error: 'x' }, ctl.getStatus);
    if (ctl.fail) return json({ error: ctl.fail }, 503);
    if (rel.endsWith('/enable')) { assert.equal(body.confirmed, true); st.enabled = true; st.state = 'waiting_for_mac'; }
    if (rel.endsWith('/disable')) { st.enabled = false; st.state = 'off'; }
    return { ...st };
  };
  return { st, ctl, handler };
}
const mount = async (d, admin = true) => { const m = await d.ssr('/src/v2/shell/NovieDiarySwitch.tsx'); await d.mount(d.React.createElement(m.NovieDiarySwitch, { admin })); await d.settle(); await d.settle(); };
const sw = (d) => d.q('[role="switch"]');
const posts = (d) => d.requests.filter((r) => r.method === 'POST').map((r) => [r.url.replace(BASE, ''), r.body]);
const click = async (d, el) => { await d.click(el); await d.settle(); await d.settle(); };

test('off by default; turning it on asks once, then waits for her computer', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mount(d);
    assert.equal(sw(d).getAttribute('aria-checked'), 'false');
    assert.match(d.text(), /can't read your Diary/);
    await click(d, sw(d));
    assert.deepEqual(posts(d), [], 'nothing is sent before the answer');
    assert.match(d.q('[data-novie-diary-confirm]').textContent, /^Novie can read your Diary until you turn this off\..*kept on her computer/);
    assert.match(d.q('[data-novie-diary-pauses]').textContent, /^Once she reads it, scheduled agents.*agent runs resumed after a restart pause if they use outside services, until you turn this off\. Workflows still start, but a step that needs an outside service fails\. Backups keep running\. Missed or failed runs aren't repeated\.$/, 'what pauses is said before turning it on');
    await click(d, d.byText('button', 'Turn on'));
    assert.deepEqual(posts(d), [['/enable', { confirmed: true }]]);
    assert.equal(sw(d).getAttribute('aria-checked'), 'true');
    assert.match(d.text(), /picks this up the next time/);
    assert.equal(d.q('[data-novie-diary-confirm]'), null);
  });
});

test('the text promises reading only, in every language: the server has no way for Novie to write', async () => {
  await withDom(server, { role: 'admin', handler: () => undefined }, async (d) => {
    const write = /write|schreib|escrib|écri|scriv|skriv|schrijv|escrev/i;
    for (const [file, name] of [['en-GB', 'EN_GB'], ['de-DE', 'DE_DE'], ['es-ES', 'ES_ES'], ['fr-FR', 'FR_FR'], ['it-IT', 'IT_IT'], ['nb-NO', 'NB_NO'], ['nl-NL', 'NL_NL'], ['pt-BR', 'PT_BR'], ['sv-SE', 'SV_SE']]) {
      const words = (await d.ssr(`/src/v2/i18n/diary/${file}.ts`))[`${name}_DIARY`];
      for (const key of Object.keys(words).filter((k) => k.startsWith('diary.novie.'))) assert.doesNotMatch(words[key], write, `${file} ${key}`);
    }
  });
});

test('once a computer has collected the access, its code is shown to compare; an odd value is not shown', async () => {
  for (const [value, shown] of [['a1b2-c3d4-e5f6-0718', true], ['<b>x</b>', false], [undefined, false]]) {
    const { handler } = world({ enabled: true, state: 'on', deviceKeyFingerprint: value });
    await withDom(server, { role: 'admin', handler }, async (d) => {
      await mount(d);
      assert.equal(d.q('[data-novie-diary-code]')?.textContent ?? null, shown ? `Code of her computer: ${value}` : null);
    });
  }
});

test('says when jobs are paused, also when they still are after switching off; a server that does not say is not paused', async () => {
  for (const [over, shown] of [[{ enabled: true, state: 'on', jobsPaused: true }, true], [{ enabled: true, state: 'on', jobsPaused: false }, false], [{ enabled: true, state: 'on' }, false], [{ jobsPaused: true }, true]]) {
    const { handler } = world(over);
    await withDom(server, { role: 'admin', handler }, async (d) => { await mount(d); assert.equal(Boolean(d.q('[data-novie-diary-paused]')), shown, JSON.stringify(over)); });
  }
});

test('Cancel sends nothing', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mount(d); await click(d, sw(d)); await click(d, d.byText('button', 'Cancel'));
    assert.deepEqual(posts(d), []); assert.equal(sw(d).getAttribute('aria-checked'), 'false');
  });
});

test('turning it off is one tap, also when the server no longer offers it', async () => {
  const { handler } = world({ enabled: true, state: 'on', available: false, unavailableReason: 'persistent_grant_disabled' });
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mount(d);
    assert.match(d.text(), /On until you turn it off/);
    await click(d, sw(d));
    assert.deepEqual(posts(d), [['/disable', {}]]);
    assert.equal(sw(d).getAttribute('aria-checked'), 'false');
  });
});

test('a failed switch-off is never shown as off', async () => {
  const w = world({ enabled: true, state: 'on' }); w.ctl.fail = 'state_unavailable';
  await withDom(server, { role: 'admin', handler: w.handler }, async (d) => {
    await mount(d); await click(d, sw(d));
    assert.equal(sw(d).getAttribute('aria-checked'), 'true');
    assert.match(d.q('[role="alert"]').textContent, /may still be on/);
  });
});

test('with two keys it asks which one and sends that id', async () => {
  const { handler } = world({ candidateTokens: [A, B] });
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await mount(d); await click(d, sw(d));
    assert.equal(d.byText('button', 'Turn on').disabled, true, 'a choice is needed');
    await click(d, d.qa('[role="radio"]')[1]); await click(d, d.byText('button', 'Turn on'));
    assert.deepEqual(posts(d), [['/enable', { confirmed: true, serviceTokenId: B.id }]]);
  });
});

test('not offered: the switch is shown disabled with the reason', async () => {
  for (const [reason, text] of [['no_service_token', /needs an app access key/], ['persistent_grant_disabled', /Not available on this server yet/], ['per_token_lock_disabled', /Not available on this server yet/]]) {
    const { handler } = world({ available: false, unavailableReason: reason, candidateTokens: [] });
    await withDom(server, { role: 'admin', handler }, async (d) => { await mount(d); assert.equal(sw(d).disabled, true); assert.match(d.text(), text); });
  }
});

test('members never ask; a server without it shows no row; a failed read can be tried again', async () => {
  const member = world();
  await withDom(server, { role: 'member', handler: member.handler }, async (d) => { await mount(d, false); assert.equal(sw(d), null); assert.deepEqual(d.requests.filter((r) => r.url.startsWith(BASE)), []); });
  for (const status of [403, 404, 405]) {
    const w = world(); w.ctl.getStatus = status;
    await withDom(server, { role: 'admin', handler: w.handler }, async (d) => { await mount(d); assert.equal(d.text().includes('Novie'), false); });
  }
  const w = world(); w.ctl.getStatus = 503;
  await withDom(server, { role: 'admin', handler: w.handler }, async (d) => {
    await mount(d); assert.match(d.text(), /Couldn't check/); assert.equal(sw(d), null, 'no switch position is guessed');
    w.ctl.getStatus = 200; await click(d, d.byText('button', 'Try again')); assert.equal(sw(d).getAttribute('aria-checked'), 'false');
  });
});

test('a damaged answer is a failed read, not "off"', async () => {
  await withDom(server, { role: 'admin', handler: () => undefined }, async (d) => {
    const m = await d.ssr('/src/v2/data/novie-diary.ts');
    assert.throws(() => m.parseNovieDiary({ state: 'off' }));
    assert.equal(m.parseNovieDiary({ enabled: true, state: 'odd' }).state, 'waiting_for_mac');
  });
});
