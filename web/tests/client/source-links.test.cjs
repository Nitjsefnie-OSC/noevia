'use strict';
// web#307: the one address rule for tool text (http(s) only, sentence punctuation off), a web search's JSON read as a short list of pages,
// and the raw text pretty-printed for the card.
const test = require('node:test'), assert = require('node:assert/strict'), fs = require('node:fs'), path = require('node:path'), vm = require('node:vm'), ts = require('typescript');
const read = (file) => fs.readFileSync(path.join(__dirname, '../..', file), 'utf8');
const load = (file) => { const exports = {}; vm.runInNewContext(ts.transpileModule(read(file), { compilerOptions: { module: ts.ModuleKind.CommonJS } }).outputText, { exports, require, URL }); return exports; };
const { parseSearchResults, SEARCH_RESULTS_MAX, linkParts, readableResult, webUrl, webSources } = load('src/shared/source-chips.ts');
const plain = (v) => JSON.parse(JSON.stringify(v));

test('the live shape, after the server note that it shortened the result, gives title, host and a short snippet', () => {
  const live = '[compacted: empty fields removed and long values shortened; 14424 → 5143 characters.] ' + JSON.stringify({
    query: 'latest Node.js LTS',
    results: [
      { url: 'https://www.herodevs.com/blog-posts/node-js-end-of-life-dates', title: 'Node.js Versions, EOL Dates', content: '#### What is the latest Node.js LTS version?\n\nNode.js 26 is the Active LTS line.' },
      { url: 'https://nodejs.org/en/about/previous-releases', title: '', content: 'Release schedule' },
    ],
  });
  assert.deepEqual(plain(parseSearchResults(live)), [
    { url: 'https://www.herodevs.com/blog-posts/node-js-end-of-life-dates', title: 'Node.js Versions, EOL Dates', host: 'herodevs.com', snippet: 'What is the latest Node.js LTS version? Node.js 26 is the Active LTS line.' },
    { url: 'https://nodejs.org/en/about/previous-releases', title: 'nodejs.org', host: 'nodejs.org', snippet: 'Release schedule' },
  ]);
});

test('only http(s) pages, each once, at most the limit; long snippets are cut', () => {
  const results = [
    { url: 'javascript:alert(1)', title: 'bad' },
    { url: 'file:///etc/passwd', title: 'bad' },
    { url: 'not a url', title: 'bad' },
    { url: 'https://a.example/x', title: 'A', content: 'x'.repeat(400) },
    { url: 'https://a.example/x', title: 'A again' },
    ...Array.from({ length: 12 }, (_, i) => ({ url: `https://p${i}.example/`, title: `P${i}` })),
  ];
  const out = parseSearchResults(JSON.stringify({ results }));
  assert.equal(out.length, SEARCH_RESULTS_MAX);
  assert.equal(out[0].url, 'https://a.example/x');
  assert.ok(out[0].snippet.length <= 160 && out[0].snippet.endsWith('…'));
  assert.equal(out.filter((r) => r.url === 'https://a.example/x').length, 1);
});

test('anything that is not a search result stays raw (null)', () => {
  for (const raw of [undefined, '', 'Results: https://nodejs.org', '{"results": "none"}', '{"results": []}', '{"items": [{"url": "https://x.example"}]}', '{"results": [{"url": "https://x.example"}', '[{"url": "https://x.example"}]']) {
    assert.equal(parseSearchResults(raw), null, String(raw));
  }
});

test('linkParts cuts text into plain pieces and http(s) links, and the pieces rejoin into the text', () => {
  const text = 'See https://en.wikipedia.org/wiki/Node.js). Or javascript:alert(1), data:text/html,x and http://a.example/b?c=1, then https://';
  const parts = plain(linkParts(text));
  assert.equal(parts.map((p) => p.text).join(''), text);
  assert.deepEqual(parts.filter((p) => p.href).map((p) => [p.text, p.href]), [
    ['https://en.wikipedia.org/wiki/Node.js', 'https://en.wikipedia.org/wiki/Node.js'],
    ['http://a.example/b?c=1', 'http://a.example/b?c=1'],
  ]);
  assert.deepEqual(plain(linkParts('no addresses here')), [{ text: 'no addresses here' }]);
});

test('webUrl keeps http(s) only', () => {
  for (const bad of ['javascript:alert(1)', 'data:text/html,x', 'file:///etc/passwd', 'ftp://x.example/', 'not a url', '']) assert.equal(webUrl(bad), null, bad);
  assert.equal(webUrl('https://x.example/a.').href, 'https://x.example/a');
});

test('webSources reads public reads only, through the same rule', () => {
  const calls = [
    { name: 'files_search', result: 'http://10.0.0.5/admin', status: 'done' },
    { name: 'web_search', result: 'https://www.a.example/x. https://b.example/', status: 'done', public: true },
    { name: 'web_search', result: 'https://c.example/', status: 'error', public: true },
  ];
  assert.deepEqual(plain(webSources(calls)), [{ url: 'https://www.a.example/x', label: 'a.example' }, { url: 'https://b.example/', label: 'b.example' }]);
});

test('readableResult indents JSON after any note and leaves other text as it is', () => {
  assert.equal(readableResult('[note] {"a":1,"b":[2]}'), '[note]\n{\n  "a": 1,\n  "b": [\n    2\n  ]\n}');
  assert.equal(readableResult('{"a":1}'), '{\n  "a": 1\n}');
  for (const raw of ['plain text', '{broken', 'Entries: {x}']) assert.equal(readableResult(raw), raw);
});

test("#4034: webSources renders concise page titles, disambiguates untitled same-domain URLs, and deduplicates fragments", () => {
  const jsonResult = JSON.stringify({
    query: "SQLite WAL mode",
    results: [
      { url: "https://sqlite.org/wal.html", title: "Write-Ahead Logging", content: "WAL mode..." },
      { url: "https://sqlite.org/wal.html#auto", title: "Write-Ahead Logging", content: "Duplicate anchor..." },
      { url: "https://sqlite.org/pragma.html", title: "Pragma statements supported by SQLite", content: "PRAGMA..." },
      { url: "https://sqlite.org/c3ref/wal_checkpoint.html", title: "", content: "Checkpoint..." },
      { url: "https://www2.sqlite.org/wal.html", title: "SQLite WAL Mirror", content: "Mirror..." },
    ],
  });
  const got = plain(webSources([{ name: "web_search", result: jsonResult, status: "done", public: true }]));
  assert.equal(got.length, 4, "fragment-only duplicate URL is deduplicated");
  assert.equal(got[0].label, "Write-Ahead Logging");
  assert.equal(got[1].label, "Pragma statements supported by SQLite");
  assert.match(got[2].label, /sqlite\.org\/.*wal_checkpoint/, "untitled same-host URL includes path snippet");
  assert.equal(got[3].label, "SQLite WAL Mirror");
  assert.equal(got.filter((x) => x.label === "sqlite.org").length, 0, "no bare duplicate domain pills");

  const plainMulti = plain(webSources([
    { name: "web_search", result: "https://sqlite.org/wal.html https://sqlite.org/pragma.html", status: "done", public: true },
  ]));
  assert.equal(plainMulti.length, 2);
  assert.notEqual(plainMulti[0].label, plainMulti[1].label, "plain-text same-host URLs are disambiguated");
  assert.match(plainMulti[0].label, /wal\.html/);
  assert.match(plainMulti[1].label, /pragma\.html/);
});
