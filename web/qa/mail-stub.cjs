'use strict';
// A made-up mail service behind the stub server ("Connect Gmail", Settings > Accounts & AI > Mail). No Google and no mailbox anywhere: the addresses are example.org,
// the "code" a fixed word. QA_MAIL=1 turns it on. The browser script stands in for Google's page and sends the browser back to /api/mail/google/back, as Google would.
//   POST /api/qa-mail {accounts:{his:{...},novie:{...}|null}, end:'here'|'service'|'silent'|'both', connect:'service'|'ok', silent:true|false}; GET reads what was asked.
const EMPTY = { state: 'none', address: null, since: null, lastRead: null, endedAt: null, reason: null, rights: [], checkedAt: null, last: null, lastTry: null };
const iso = (ago = 0) => new Date(Date.now() - ago).toISOString();
const connected = () => ({ ...EMPTY, state: 'connected', address: 'someone@example.org', since: iso(), rights: ['read'], checkedAt: iso() });

module.exports = (on) => {
  if (!on) return { flag: {}, serve: () => false };
  const s = { accounts: { his: { ...EMPTY } }, end: 'both', connect: 'ok', silent: false, asked: [] };
  return {
    flag: { mail: true },
    /** True when the request was for here. */
    serve(req, res, p, b, query) {
      const json = (v, status = 200) => { res.writeHead(status, { 'content-type': 'application/json', 'cache-control': 'no-store' }); res.end(JSON.stringify(v)); return true; };
      if (p === '/api/qa-mail') {
        if (req.method === 'GET') return json({ asked: s.asked });
        for (const [id, more] of Object.entries(b.accounts ?? {})) { if (more) s.accounts[id] = { ...EMPTY, ...more }; else delete s.accounts[id]; }
        for (const k of ['end', 'connect', 'silent']) if (b[k] !== undefined) s[k] = b[k];
        return json({ ok: true });
      }
      if (!p.startsWith('/api/mail/')) return false;
      if (p === '/api/mail/google/back') {
        const result = String(query.get('result') || 'connected');
        const id = result === 'not_here' ? null : 'his';
        if (id) s.accounts.his = result === 'connected' ? connected() : { ...EMPTY, lastTry: result === 'other_account' ? { address: 'another.person@example.org', at: iso() } : null };
        res.writeHead(303, { location: `/#/settings/accounts-ai?${id ? `mail=${id}&` : ''}result=${encodeURIComponent(result)}`, 'referrer-policy': 'no-referrer', 'cache-control': 'no-store' });
        res.end();
        return true;
      }
      s.asked.push(`${req.method} ${p}`);
      if (s.silent) return json({ error: 'QA' }, 500);
      if (p === '/api/mail/accounts') return json({ accounts: Object.entries(s.accounts).map(([id, a]) => ({ id, ...a })) });
      const [, id, connect] = /^\/api\/mail\/accounts\/(\w+)(\/connect)?$/.exec(p) ?? [];
      const a = s.accounts[id];
      if (!a) return json({ error: 'QA' }, 404);
      if (connect && req.method === 'POST') {
        if (s.connect === 'service') return json({ error: 'QA', code: 'service' }, 503);
        if (a.state === 'connected') return json({ error: 'QA', code: 'connected' }, 409);
        s.accounts[id] = { ...EMPTY, state: 'waiting' };
        return json({ url: 'https://accounts.google.com/made-up-for-qa', until: iso(-600000) });
      }
      if (!connect && req.method === 'DELETE') {
        if (s.end === 'service') return json({ error: 'QA', code: 'service' }, 503);
        if (s.end === 'silent') return json({ error: 'QA' }, 502);
        s.accounts[id] = { ...EMPTY };
        return json({ disconnected: true, revokedAtGoogle: s.end === 'both' });
      }
      return json({ error: 'QA' }, 405);
    },
  };
};
