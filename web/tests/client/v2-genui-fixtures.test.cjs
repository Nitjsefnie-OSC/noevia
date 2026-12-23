// Runs the shared generative-UI fixture corpus (tests/fixtures/genui/spec-v1) through the web validator.
// The server's Rust validator runs the same files and must give the same verdict, reason code and path.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { loadSchema } = require('./genui-schema-loader.cjs');

const schema = loadSchema();
const { validateSpec, validateSpecText, REASON_CODES } = schema;
const DIR = path.join(__dirname, '../fixtures/genui/spec-v1');
const words = JSON.parse(fs.readFileSync(path.join(DIR, 'words.json'), 'utf8'));

const load = (kind) => fs.readdirSync(path.join(DIR, kind)).filter((f) => f.endsWith('.json')).sort().map((f) => {
  const text = fs.readFileSync(path.join(DIR, kind, f), 'utf8');
  return { kind, file: f, text, json: JSON.parse(text) };
});
const valid = load('valid');
const invalid = load('invalid');
const all = [...valid, ...invalid];

for (const f of all) {
  test(`fixture ${f.kind}/${f.file}`, () => {
    // A case with "spec_text" is raw JSON text (it needs the duplicate-key check); the others are parsed values.
    const text = typeof f.json.spec_text === 'string';
    const r = text ? validateSpecText(f.json.spec_text) : validateSpec(f.json.spec);
    if (f.kind === 'valid') {
      assert.equal(f.json.expect.valid, true);
      assert.equal(r.ok, true, `${f.json.description} -> ${r.reason}`);
    } else {
      assert.equal(f.json.expect.valid, false);
      assert.equal(r.ok, false, `${f.json.description} was accepted`);
      assert.equal(r.code, f.json.expect.code, `${f.json.description} -> ${r.code} at ${r.path} (${r.reason})`);
      assert.equal(r.path, f.json.expect.path, `${f.json.description} -> ${r.code} at ${r.path}`);
    }
    // "preview" says what the web preview (experimental types switched on) answers.
    if (f.json.preview) assert.equal((text ? validateSpecText(f.json.spec_text, { experimental: true }) : validateSpec(f.json.spec, { experimental: true })).ok, f.json.preview.valid);
  });
}

test('the corpus is big enough and well formed: every file has a description, a spec and an expectation, with known reason codes', () => {
  assert.ok(all.length >= 200, `only ${all.length} fixtures`);
  assert.ok(valid.length >= 35 && invalid.length >= 165);
  // the README states the counts, and they must be right
  const readme = fs.readFileSync(path.join(DIR, 'README.md'), 'utf8');
  assert.ok(readme.includes(`${all.length} cases (${valid.length} valid, ${invalid.length} invalid)`), `README must say "${all.length} cases (${valid.length} valid, ${invalid.length} invalid)"`);
  const names = new Set();
  for (const f of all) {
    assert.match(f.file, /^\d{3}-[a-z0-9-]+\.json$/, f.file);
    assert.ok(!names.has(f.file.slice(4)), `duplicate name ${f.file}`);
    names.add(f.file.slice(4));
    const keys = Object.keys(f.json).sort();
    const body = typeof f.json.spec_text === 'string' ? 'spec_text' : 'spec';
    assert.deepEqual(keys, (f.json.preview ? ['description', 'expect', 'preview', body] : ['description', 'expect', body]).sort(), f.file);
    if (body === 'spec_text') { if (f.json.expect.code === 'bad_json') assert.throws(() => JSON.parse(f.json.spec_text), f.file); else JSON.parse(f.json.spec_text); }
    assert.equal(typeof f.json.description, 'string');
    assert.ok(f.json.description.length > 10, f.file);
    if (f.kind === 'valid') assert.deepEqual(f.json.expect, { valid: true });
    else {
      assert.deepEqual(Object.keys(f.json.expect).sort(), ['code', 'path', 'valid']);
      assert.ok(REASON_CODES.includes(f.json.expect.code), `${f.file}: unknown code ${f.json.expect.code}`);
      assert.match(f.json.expect.path, /^spec(\.[A-Za-z]+|\[\d+\])*$/, f.file);
    }
  }
  assert.equal(new Set(all.map((f) => f.json.description)).size, all.length, 'every description is different');
});

test('the corpus covers the rules that matter: every secret language, hidden characters, markup, role and approval words, every cap', () => {
  const has = (re) => assert.ok(invalid.some((f) => re.test(f.file)), `no fixture ${re}`);
  for (const lang of ['en', 'de', 'es', 'fr', 'it', 'nb', 'nl', 'pt', 'sv']) has(new RegExp(`secret-label-${lang}\\.json`));
  for (const re of [/hidden-zero-width-space/, /hidden-zero-width-joiner/, /hidden-bidi-override/, /hidden-bidi-isolate/, /hidden-byte-order-mark/, /hidden-tag-character/, /markup-html-tag/, /markup-entity/, /markup-javascript-scheme/, /mixed-latin-and-cyrillic/,
    /confirm-yes-label-approve/, /confirm-no-label-deny-german/, /confirm-question-starts-with-system/, /title-starts-with-system-spanish/, /seven-parts/, /size-16385/, /approval-component-is-gone/, /experimental-code/, /diagram-arrow-to-a-box-that-is-not-there/, /checklist-row-with-an-action/,
    // W1.1: one fixture per class of hole
    /duplicate-key-hides-9000-levels/, /duplicate-key-hides-8000-levels/, /nesting-exactly-32-levels/, /nesting-33-levels/, /nesting-8000-levels-without-duplicates/, /text-padded-with-spaces-to-16385-bytes/, /text-is-not-json/,
    /negative-squared/, /negative-circled/, /secret-written-in-circled/, /regional-indicator/, /cherokee/, /secret-pin-spelled-with-dots/, /secret-iban-spelled-with-spaces/, /secret-word-spelled-with-dots/, /enclosing-mark-inside/, /spacing-mark-inside/,
    /secret-pin-dots-after-words/, /secret-pin-spaced-inside-a-sentence/, /secret-pin-dots-then-digit-and-letter/, /secret-cvv-dots-then-digit/, /secret-cvv-spaced-then-digit-and-word/, /secret-word-dots-then-word/, /secret-otp-spaced-then-word/, /secret-iban-spaced-then-word/,
    // W1.2: escaped and nested duplicate keys
    /duplicate-key-second-spelling-has-an-escape/, /duplicate-key-both-spellings-have-escapes/, /duplicate-key-escape-digits-differ-in-case/, /duplicate-key-escaped-solidus/, /duplicate-key-escaped-astral-character/, /duplicate-key-label-twice-in-a-field/, /duplicate-key-escaped-label-twice-in-a-field/, /duplicate-key-kind-twice-in-a-field-of-the-second-part/,
    /eight-enclosing-marks/, /five-spacing-marks/, /prompt-is-only-an-enclosing-mark/, /prompt-is-only-a-variation-selector/, /hidden-musical-null-notehead/, /hidden-arabic-pound-mark-above/, /hidden-language-tag-character/]) has(re);
  assert.ok(valid.some((f) => /text-exactly-16384-bytes/.test(f.file) && typeof f.json.spec_text === 'string'), 'a valid raw text of exactly 16384 bytes');
  assert.ok(valid.some((f) => /text-exactly-16384-bytes/.test(f.file) && Buffer.byteLength(f.json.spec_text, 'utf8') === 16384), 'and it really is 16384 bytes');
  const codes = new Set(invalid.map((f) => f.json.expect.code));
  for (const c of ['secret_label', 'role_word', 'hidden_character', 'html_markup', 'mixed_script', 'too_large', 'too_many_nodes', 'string_too_long', 'list_too_long', 'list_too_short', 'unknown_key', 'missing_key', 'bad_version', 'unknown_component', 'experimental_component', 'duplicate_id', 'bad_id', 'bad_number', 'bad_enum', 'bad_field_range', 'row_width', 'root_or_nodes', 'not_object', 'bad_type', 'empty_string', 'bad_field_options', 'duplicate_key', 'too_many_marks', 'number_out_of_range', 'too_deep', 'bad_json']) assert.ok(codes.has(c), `no fixture with code ${c}`);
});

test('W1.2: the new valid single-letter runs are safe against EVERY secret word (all nine languages), and the new refusals are really runs', () => {
  // every label of the W1.2 valid fixture must hold no secret word anywhere inside any of its runs
  const v = valid.find((f) => /runs-of-single-letters-that-are-not-secrets/.test(f.file));
  assert.ok(v, 'the valid runs fixture exists');
  const labels = v.json.spec.root.fields.map((x) => x.label);
  assert.equal(labels.length, 7);
  const entries = words.secret.tokens.map((e) => e.split(' ').join(''));
  for (const label of labels) {
    // the plain spelling of the run: the letters and digits of one-character words in a row
    const toks = label.toLowerCase().split(/[^a-z0-9]+/).filter(Boolean);
    const runs = []; let run = '';
    for (const t of toks) { if (t.length === 1) run += t; else { if (run) runs.push(run); run = ''; } }
    if (run) runs.push(run);
    for (const r of runs) for (const e of entries) assert.ok(!r.includes(e), `"${label}": the run "${r}" holds the secret word "${e}"`);
  }
  // and each refused run fixture does hold an entry in its run
  for (const f of invalid.filter((x) => /^1(1\d|2[01])-secret-/.test(x.file))) {
    if (!f.json.spec) continue;
    const label = f.json.spec.root.fields[0].label;
    const toks = label.toLowerCase().split(/[^a-z0-9]+/).filter(Boolean);
    const runs = []; let run = '';
    for (const t of toks) { if (t.length === 1) run += t; else { if (run) runs.push(run); run = ''; } }
    if (run) runs.push(run);
    assert.ok(runs.some((r) => entries.some((e) => r.includes(e))), `${f.file}: "${label}" has no run with a secret word`);
  }
});

test('W1.2: the README states the run rule (substring of the squashed run), the unescaped key rule and the two known limits', () => {
  const readme = fs.readFileSync(path.join(DIR, 'README.md'), 'utf8');
  for (const needle of ['maximal', 'substring of a spelled-out run', 'unescaped', 'before** it compares', 'Known limits', 'Burmese', 'exactly 4 combining marks', 'U+200D', 'U+200C', 'emoji sequences', 'Persian']) assert.ok(readme.includes(needle), `README does not mention ${needle}`);
});

test('the shared word lists in words.json are the same as the ones in schema.ts', () => {
  const same = (a, b, what) => assert.equal(JSON.stringify(a), JSON.stringify(b), `${what} differ between words.json and schema.ts`);
  same(words.hidden_ranges, schema.HIDDEN_RANGES, 'hidden ranges');
  same(words.fold, schema.FOLD, 'fold table');
  same(words.secret.sub, schema.SECRET_WORDS.sub, 'secret words (inside)');
  same(words.secret.tokens, schema.SECRET_WORDS.tokens, 'secret words (whole)');
  same(words.role_start, schema.ROLE_START, 'role-start words');
  same(words.role_anywhere, schema.ROLE_ANYWHERE, 'role-anywhere words');
  same(words.reserved_ids, schema.RESERVED_IDS, 'reserved ids');
  same(words.approval_label, schema.APPROVAL_LABEL, 'approval-label words');
  assert.equal(words.version, 1);
  // needles are written in folded form: lower case, no accents, and not changed by folding again
  for (const w of [...words.secret.sub, ...words.role_start, ...words.role_anywhere, ...words.approval_label]) assert.match(w, /^[a-z]+$/, w);
  for (const w of words.secret.tokens) assert.match(w, /^[a-z0-9]+( [a-z0-9]+)*$/, w);
  for (const [k, v] of Object.entries(words.fold)) { assert.equal(Array.from(k).length, 1); assert.match(v, /^[a-z]+$/); }
});

// Characters a person cannot see in a review. They must be written as \\u escapes in the files.
const INVISIBLE = [0xa0, 0xad, 0x34f, 0x61c, 0x115f, 0x1160, 0x180e, 0x200b, 0x200c, 0x200d, 0x200e, 0x200f, 0x2028, 0x2029, 0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x202f, 0x600, 0x70f, 0x2060, 0x2061, 0x2062, 0x2063, 0x2064, 0x2066, 0x2067, 0x2068, 0x2069, 0x2800, 0x3164, 0xfe0f, 0xfeff, 0xffa0, 0xe0041];

test('the corpus holds no real model names (synthetic names only) and no unwanted hidden characters in the raw files', () => {
  const MODEL = /\b(gpt|claude|gemini|gemma|llama|qwen|mistral|mixtral|deepseek|phi-?\d|opus|sonnet|haiku|grok|o\d-mini)\b/i;
  for (const f of all) {
    assert.doesNotMatch(f.text, MODEL, f.file);
    // hidden characters are written as \u escapes, so a person can see them in review; raw ones would be invisible
    for (const ch of f.text) assert.ok(!INVISIBLE.includes(ch.codePointAt(0)), `${f.file} holds a raw invisible character (U+${ch.codePointAt(0).toString(16)})`);
  }
  assert.doesNotMatch(JSON.stringify(words), MODEL);
});

test('the README names every reason code and every file kind', () => {
  const readme = fs.readFileSync(path.join(DIR, 'README.md'), 'utf8');
  for (const c of REASON_CODES) assert.ok(readme.includes(`\`${c}\``), `README does not explain ${c}`);
  for (const w of ['valid/', 'invalid/', 'words.json', 'expect', 'preview', 'code points', 'compact']) assert.ok(readme.includes(w), `README does not mention ${w}`);
});

test('the README states the final order of the checks: size of the raw text, bad_json, too_deep, duplicate_key, then not_object and the compact size', () => {
  const readme = fs.readFileSync(path.join(DIR, 'README.md'), 'utf8');
  const from = readme.indexOf('## Order of the checks');
  const section = readme.slice(from, readme.indexOf('Inside a node, after'));
  assert.ok(from > 0 && section.length > 200);
  const at = (needle) => { const i = section.indexOf(needle); assert.ok(i >= 0, `the order section does not mention ${needle}`); return i; };
  const order = [at('(`too_large`, path `spec`). This runs before'), at('`bad_json`'), at('`too_deep`'), at('`duplicate_key`'), at('`not_object`'), at('compact JSON must not be over 16384 bytes'), at('`unknown_key`'), at('`bad_version`'), at('`duplicate_id`')];
  assert.deepEqual([...order].sort((a, b) => a - b), order, 'the order section lists the checks in the wrong order');
  assert.ok(section.includes('before** `not_object`'), 'it says in words that bad_json, too_deep and duplicate_key come before not_object');
});

test('the hidden-character list in the README and in words.json holds the musical, Arabic and tag characters', () => {
  const readme = fs.readFileSync(path.join(DIR, 'README.md'), 'utf8');
  for (const needle of ['U+1D159', 'U+1D173–1D17A', 'U+0890–0891', 'Me']) assert.ok(readme.includes(needle), `README does not mention ${needle}`);
  const hidden = (c) => words.hidden_ranges.some(([lo, hi]) => c >= lo && c <= hi);
  for (const c of [0x1d159, 0x1d173, 0x1d17a, 0x890, 0x891, 0xe0001, 0xe0020, 0xe007f]) assert.ok(hidden(c), `U+${c.toString(16)} is not hidden`);
  assert.ok(!hidden(0x1d15a) && !hidden(0x88f) && !hidden(0x892), 'the new ranges are no wider than they should be');
});

test('the answer fixtures: each card is valid, each answer has the shape of the rule book, and the README states their number', () => {
  const answers = load('answers');
  assert.ok(answers.length >= 19);
  assert.ok(fs.readFileSync(path.join(DIR, 'README.md'), 'utf8').includes(`**${answers.length} answers**`), `README must say "${answers.length} answers"`);
  assert.equal(schema.LIMITS.otherLength, 200);
  for (const f of answers) {
    assert.match(f.file, /^\d{3}-[a-z0-9-]+\.json$/, f.file);
    assert.deepEqual(Object.keys(f.json).sort(), ['answer', 'description', 'expect', 'spec'], f.file);
    assert.equal(validateSpec(f.json.spec).ok, true, f.file);
    assert.deepEqual(Object.keys(f.json.answer).sort(), ['event', 'nodeId', 'value'], f.file);
    assert.equal(f.json.expect.valid, Number(f.file.slice(0, 3)) < 100, f.file);
    if (f.json.expect.valid && f.json.answer.event === 'choices') assert.ok(f.json.expect.parts.length > 1 && f.json.expect.parts.every((x) => typeof x.said === 'string'), f.file);
    else if (f.json.expect.valid) assert.equal(typeof f.json.expect.said, 'string', f.file);
    else { assert.ok(REASON_CODES.includes(f.json.expect.code), f.file); assert.match(f.json.expect.path, /^answer(\.(nodeId|event|value|selected|other)|\[\d+\])+$/, `${f.file}: a path names a place, never an id`); }
  }
});
