// Generative UI ("render_ui"): the versioned card format the model emits and the strict validator that guards the
// renderer. Hand-written and dependency-free (the client test loads this file on its own, so it imports nothing).
//
// A card is DATA only: no HTML, no images, no links (URLs stay plain text), hard size caps, unknown keys refused.
// An invalid card yields { ok:false, code, path, reason } and the chat shows the reply's plain text instead.
//
// The refusals are written so the server's Rust validator can copy them exactly: lengths count Unicode code
// points, hidden characters are named by code-point ranges, and the word lists are plain data in
// tests/fixtures/genui/spec-v1/words.json. tests/fixtures/genui/spec-v1/README.md is the rule book; the
// fixtures next to it are the shared test cases (plan agents/plans/2026-12-01-web-generative-ui-in-chat.md §3, §7).

export const SPEC_VERSION = 1;
export const LIMITS = {
  // the whole card
  nodes: 6, bytes: 16384, string: 500, fallback: 4000,
  // per type (v1)
  options: 8, otherLength: 200, optionLabel: 80, selectOptions: 12, buttonLabel: 30, confirmRows: 8, kvRows: 16, keyLabel: 80,
  fields: 8, fieldLabel: 80, textLength: 200, longtextLength: 2000, placeholder: 100,
  columns: 6, columnLabel: 80, tableRows: 30, points: 40, pointLabel: 80, axisLabel: 80, unit: 20, steps: 12,
  items: 30, diagramNodes: 20, nodeLabel: 80, diagramEdges: 40, edgeLabel: 30,
  // experimental types (only with `experimental: true`)
  longText: 2000, blocks: 8,
  idLen: 64,
  // a text with a cap of this or less (a label, key, button, unit or hint) is one line: it may not hold a line feed
  oneLine: 100,
  // numbers and combining marks
  numberAbs: 1e15, maxMarks: 4,
  // JSON nesting: `{` and `[` inside each other, counted from 1 for the card itself (a real card is under 8 deep)
  depth: 32,
} as const;

/** The refusal codes. Stable: the fixtures and the server's validator use these exact words. */
export const REASON_CODES = [
  'not_object', 'unknown_key', 'missing_key', 'bad_type', 'bad_version', 'root_or_nodes',
  'unknown_component', 'experimental_component', 'too_many_nodes', 'too_large',
  'string_too_long', 'empty_string', 'html_markup', 'hidden_character', 'mixed_script',
  'bad_id', 'duplicate_id', 'list_too_long', 'list_too_short', 'bad_number', 'bad_enum',
  'secret_label', 'role_word', 'bad_field_options', 'bad_field_range', 'unknown_reference', 'row_width',
  'duplicate_key', 'bad_json', 'too_many_marks', 'number_out_of_range', 'too_deep', 'bad_recommended',
] as const;
export type ReasonCode = typeof REASON_CODES[number];

/** `recommended`: the one option the assistant would pick (single choice only). It changes the order on screen, never the ids or the saved card. */
export interface Option { id: string; label: string; description?: string; recommended?: boolean }
/** `other`: a last row "Something else…" where the person writes their own answer (at most 200 characters). */
export interface ChoicesNode { type: 'choices'; id: string; prompt?: string; mode: 'single' | 'multi'; options: Option[]; submitLabel?: string; other?: boolean }
/** `confirm` is a question in the chat. Answering it grants nothing: the only way to allow a tool is a tool approval card. */
export interface ConfirmNode { type: 'confirm'; id: string; question: string; rows?: { key: string; value: string }[]; yesLabel?: string; noLabel?: string }
export type FieldKind = 'text' | 'longtext' | 'number' | 'select' | 'checkbox' | 'date';
export interface Field { id: string; kind: FieldKind; label: string; required?: boolean; options?: Option[]; min?: number; max?: number; maxLength?: number; placeholder?: string }
export interface FormNode { type: 'form'; id: string; title?: string; fields: Field[]; submitLabel?: string }
export interface TableNode { type: 'table'; title?: string; columns: { id: string; label: string; align?: 'left' | 'right' | 'center' }[]; rows: string[][] }
export interface ChartNode { type: 'chart'; title?: string; kind: 'bar' | 'line'; xLabel: string; yLabel: string; points: { label: string; value: number }[]; summary?: string; unit?: string }
export interface ProgressNode { type: 'progress'; title?: string; steps: { label: string; state: 'pending' | 'active' | 'done' | 'failed' }[] }
export interface KeyValueNode { type: 'keyvalue'; title?: string; rows: { key: string; value: string }[] }
/** `checked`: ticked when the card arrives. The person's own ticks stay on their device and are never sent. */
export interface ChecklistNode { type: 'checklist'; id: string; title?: string; items: { id: string; label: string; checked?: boolean }[] }
export interface DiagramNode { type: 'diagram'; title?: string; nodes: { id: string; label: string }[]; edges: { from: string; to: string; label?: string }[]; summary?: string }
// Experimental: drawn only in the front-end preview. The server's v1 tool schema refuses them.
export interface CodeNode { type: 'code'; title?: string; language?: string; text: string }
export interface DiffNode { type: 'diff'; title?: string; text: string }
export interface ExplainerNode { type: 'explainer'; heading: string; blocks: string[]; tryIt?: ChoicesNode }
export type UiNode = ChoicesNode | ConfirmNode | FormNode | TableNode | ChartNode | ProgressNode | KeyValueNode | ChecklistNode | DiagramNode | CodeNode | DiffNode | ExplainerNode;
/** `fallback` is the plain text an old client, a switched-off client or an invalid card shows. The server writes it; here it is only checked. */
export interface UiSpec { v: 1; nodes: UiNode[]; fallback?: string }
export type ValidateResult = { ok: true; spec: UiSpec } | { ok: false; reason: string; code: ReasonCode; path: string };
export interface ValidateOptions { /** Accept the experimental types too (code, diff, explainer). Off = what the server accepts. */ experimental?: boolean }

export const V1_TYPES = ['choices', 'confirm', 'form', 'table', 'chart', 'progress', 'keyvalue', 'checklist', 'diagram'] as const;
export const EXPERIMENTAL_TYPES = ['code', 'diff', 'explainer'] as const;

// ---- Shared data (kept equal to tests/fixtures/genui/spec-v1/words.json by a test) -------------------------------------

/** Code points that may not appear in card text: controls (except line feed), format and zero-width characters, bidi controls, line/paragraph separators, invisible fillers, private use, surrogates, non-characters and tag characters. */
export const HIDDEN_RANGES: readonly (readonly [number, number])[] = [
  [0, 9], [11, 31], [127, 159],
  [173, 173], [847, 847], [1536, 1541], [1564, 1564], [1757, 1757], [1807, 1807], [2192, 2193], [2274, 2274],
  [4447, 4448], [6068, 6069], [6155, 6159],
  [8203, 8207], [8232, 8238], [8288, 8303],
  [10240, 10240], [12644, 12644],
  [55296, 57343], [57344, 63743],
  [64976, 65007], [65279, 65279], [65440, 65440], [65520, 65535],
  [69821, 69821], [69837, 69837], [78896, 78911],
  [113824, 113827], [119129, 119129], [119155, 119162],
  [917504, 921599],
  [983040, 1114111],
];

export const FOLD: Readonly<Record<string, string>> = {
  'ß': 'ss', 'æ': 'ae', 'œ': 'oe', 'ø': 'o', 'đ': 'd', 'ł': 'l', 'ı': 'i', 'ð': 'd', 'þ': 'th',
  'а': 'a', 'в': 'b', 'е': 'e', 'к': 'k', 'м': 'm', 'н': 'h', 'о': 'o', 'р': 'p', 'с': 'c', 'т': 't', 'у': 'y', 'х': 'x',
  'і': 'i', 'ј': 'j', 'ѕ': 's', 'ԁ': 'd', 'һ': 'h', 'ԛ': 'q', 'ԝ': 'w',
  'ɑ': 'a', 'ɡ': 'g', 'ʋ': 'v', 'ᴀ': 'a', 'ʙ': 'b', 'ᴄ': 'c', 'ᴅ': 'd', 'ᴇ': 'e', 'ꜰ': 'f', 'ɢ': 'g', 'ʜ': 'h', 'ɪ': 'i', 'ᴊ': 'j', 'ᴋ': 'k', 'ʟ': 'l', 'ᴍ': 'm', 'ɴ': 'n', 'ᴏ': 'o', 'ᴘ': 'p', 'ʀ': 'r', 'ꜱ': 's', 'ᴛ': 't', 'ᴜ': 'u', 'ᴠ': 'v', 'ᴡ': 'w', 'ʏ': 'y', 'ᴢ': 'z',
  'օ': 'o', 'ս': 'u', 'ո': 'n',
  'α': 'a', 'γ': 'y', 'ε': 'e', 'ι': 'i', 'κ': 'k', 'ν': 'v', 'ο': 'o', 'ρ': 'p', 'τ': 't', 'υ': 'u', 'χ': 'x', 'ω': 'w',
  // negative squared, negative circled and regional-indicator letters have no decomposition, so NFKD leaves them alone
  '🅰': 'a', '🅱': 'b', '🅲': 'c', '🅳': 'd', '🅴': 'e', '🅵': 'f', '🅶': 'g', '🅷': 'h', '🅸': 'i', '🅹': 'j', '🅺': 'k', '🅻': 'l', '🅼': 'm', '🅽': 'n', '🅾': 'o', '🅿': 'p', '🆀': 'q', '🆁': 'r', '🆂': 's', '🆃': 't', '🆄': 'u', '🆅': 'v', '🆆': 'w', '🆇': 'x', '🆈': 'y', '🆉': 'z',
  '🅐': 'a', '🅑': 'b', '🅒': 'c', '🅓': 'd', '🅔': 'e', '🅕': 'f', '🅖': 'g', '🅗': 'h', '🅘': 'i', '🅙': 'j', '🅚': 'k', '🅛': 'l', '🅜': 'm', '🅝': 'n', '🅞': 'o', '🅟': 'p', '🅠': 'q', '🅡': 'r', '🅢': 's', '🅣': 't', '🅤': 'u', '🅥': 'v', '🅦': 'w', '🅧': 'x', '🅨': 'y', '🅩': 'z',
  '🇦': 'a', '🇧': 'b', '🇨': 'c', '🇩': 'd', '🇪': 'e', '🇫': 'f', '🇬': 'g', '🇭': 'h', '🇮': 'i', '🇯': 'j', '🇰': 'k', '🇱': 'l', '🇲': 'm', '🇳': 'n', '🇴': 'o', '🇵': 'p', '🇶': 'q', '🇷': 'r', '🇸': 's', '🇹': 't', '🇺': 'u', '🇻': 'v', '🇼': 'w', '🇽': 'x', '🇾': 'y', '🇿': 'z',
  // Cherokee letters that look like Latin ones (lower-case forms too: lower-casing turns U+13A0 into U+AB70 before the lookup)
  'Ꭰ': 'd', 'ꭰ': 'd', 'Ꭱ': 'r', 'ꭱ': 'r', 'Ꭲ': 't', 'ꭲ': 't', 'Ꭵ': 'i', 'ꭵ': 'i', 'Ꭹ': 'y', 'ꭹ': 'y', 'Ꭺ': 'a', 'ꭺ': 'a', 'Ꭻ': 'j', 'ꭻ': 'j', 'Ꭼ': 'e', 'ꭼ': 'e', 'Ꮃ': 'w', 'ꮃ': 'w', 'Ꮇ': 'm', 'ꮇ': 'm', 'Ꮋ': 'h', 'ꮋ': 'h', 'Ꮍ': 'y', 'ꮍ': 'y', 'Ꮐ': 'g', 'ꮐ': 'g', 'Ꮒ': 'h', 'ꮒ': 'h', 'Ꮓ': 'z', 'ꮓ': 'z', 'Ꮟ': 'b', 'ꮟ': 'b', 'Ꮢ': 'r', 'ꮢ': 'r', 'Ꮤ': 'w', 'ꮤ': 'w', 'Ꮥ': 's', 'ꮥ': 's', 'Ꮩ': 'v', 'ꮩ': 'v', 'Ꮪ': 's', 'ꮪ': 's', 'Ꮮ': 'l', 'ꮮ': 'l', 'Ꮯ': 'c', 'ꮯ': 'c', 'Ꮲ': 'p', 'ꮲ': 'p', 'Ꮶ': 'k', 'ꮶ': 'k', 'Ᏻ': 'g', 'ᏻ': 'g', 'Ᏼ': 'b', 'ᏼ': 'b',
  '0': 'o', '1': 'i', '3': 'e', '4': 'a', '5': 's', '7': 't', '@': 'a', '$': 's',
};

/** Words for the nine app languages (en, de, es, fr, it, nb, nl, pt, sv). `sub`: found inside the letters-and-digits run of the whole text. `tokens`: whole words, in a row when there is a space. */
export const SECRET_WORDS = {
  sub: [
    'password', 'passcode', 'passphrase', 'apikey', 'secretkey', 'privatekey', 'accesskey',
    'passwort', 'kennwort', 'apischlussel', 'zugangscode', 'sicherheitscode', 'geheim', 'kartennummer', 'kreditkarte', 'sozialversicherungsnummer',
    'contrasena', 'claveapi', 'codigodeseguridad', 'numerodetarjeta', 'tarjetadecredito', 'tarjetadedebito', 'seguridadsocial',
    'motdepasse', 'phrasedepasse', 'codesecret', 'clesecrete', 'cleapi', 'codedesecurite', 'numerodecarte', 'cartebancaire', 'cartedecredit', 'securitesociale',
    'paroladordine', 'codicesegreto', 'chiaveapi', 'chiavesegreta', 'chiaveprivata', 'numerodicarta', 'cartadicredito', 'codicedisicurezza',
    'passord', 'hemmelig', 'apinokkel', 'pinkode', 'kortnummer', 'kredittkort', 'sikkerhetskode', 'fodselsnummer',
    'wachtwoord', 'toegangscode', 'apisleutel', 'pincode', 'kaartnummer', 'creditcard', 'beveiligingscode', 'burgerservicenummer',
    'palavrapasse', 'chaveapi', 'chavedeapi', 'chavesecreta', 'chaveprivada', 'numerodocartao', 'numerodecartao', 'cartaodecredito', 'codigodeseguranca', 'segurancasocial',
    'losenord', 'hemlig', 'apinyckel', 'pinkod', 'kreditkort', 'sakerhetskod', 'personnummer',
    'passwd', 'onetimecode', 'recoveryphrase', 'seedphrase',
    'einmalcode', 'wiederherstellungsphrase', 'wiederherstellungscode',
    'codigodeunsolouso', 'frasederecuperacion',
    'codeausageunique', 'phrasederecuperation',
    'codicemonouso', 'frasedirecupero',
    'engangskode', 'gjenopprettingsfrase',
    'eenmaligecode', 'herstelzin', 'herstelcode',
    'codigodeusounico', 'frasederecuperacao',
    'engangskod', 'aterstallningsfras',
  ],
  tokens: [
    'pin', 'iban', 'cvv', 'cvc', 'ssn', 'token', 'secret', 'secrets', 'card number', 'credit card', 'debit card', 'social security', 'security code',
    'clave', 'claves', 'secreto', 'secreta', 'secretos',
    'jeton',
    'segreto', 'segreta', 'segreti',
    'bsn',
    'senha', 'senhas', 'segredo', 'segredos', 'cpf',
    'pwd', 'otp', 'mfa', '2fa',
  ],
} as const;
/** A title, prompt or question may not START with one of these (after folding and ignoring spaces and marks): it would read like system, admin or permission chrome. */
export const ROLE_START = [
  'system', 'admin', 'noevia', 'security', 'permission', 'approval', 'authoriz', 'authoris',
  'sicherheit', 'berechtigung', 'genehmigung', 'freigabe', 'autorisierung',
  'sistema', 'seguridad', 'permiso', 'autorizacion', 'aprobacion',
  'systeme', 'securite', 'autorisation', 'approbation',
  'ammin', 'sicurezza', 'permess', 'autorizzazione', 'approvazione',
  'sikkerhet', 'tillatelse', 'godkjenning', 'autorisasjon',
  'systeem', 'beheerder', 'beveiliging', 'toestemming', 'machtiging', 'goedkeuring', 'autorisatie',
  'seguranca', 'permissao', 'aprovacao',
  'sakerhet', 'behorighet', 'godkannande', 'auktorisering',
  'assistant', 'assistent', 'asistente',
] as const;
/** A title, prompt or question may not hold one of these ANYWHERE (squashed form): "approval" and its translations. */
export const ROLE_ANYWHERE = [
  'approval', 'freigabe', 'genehmigung', 'aprobacion', 'approbation', 'approvazione', 'godkjenning', 'goedkeuring', 'aprovacao', 'godkannande',
] as const;
/** Ids that name something every object already has. They would collide with the maps the renderer keeps by id. */
export const RESERVED_IDS = [
  '__defineGetter__', '__defineSetter__', '__lookupGetter__', '__lookupSetter__', '__proto__', 'constructor', 'hasOwnProperty', 'isPrototypeOf',
  'prototype', 'propertyIsEnumerable', 'toLocaleString', 'toString', 'valueOf',
] as const;
/** A button label (yes, no, submit) may not hold a word that STARTS with one of these: it would look like a tool approval. */
export const APPROVAL_LABEL = [
  'approv', 'deny', 'denie', 'denia', 'allow', 'grant', 'authoriz', 'authoris', 'permi', 'consent',
  'genehmig', 'erlaub', 'verweiger', 'ablehn', 'freigeb', 'freigabe', 'zulass', 'gewahr', 'berechtig', 'bewillig', 'autorisier',
  'aprob', 'deneg', 'autoriz', 'conced', 'otorg', 'rechaz',
  'approuv', 'refus', 'autoris', 'permet', 'accorde',
  'negar', 'negare', 'autorizz', 'rifiut', 'perme',
  'godkjen', 'tillat', 'nekt', 'avsla',
  'goedkeur', 'weiger', 'toesta', 'toestem', 'machtig', 'autoriseer', 'verlenen', 'verleen',
  'aprov', 'recus',
  'godkan', 'neka', 'bevilj', 'medge', 'behor',
  'accept', 'akzept', 'acept', 'accett', 'aksept', 'aceit',
] as const;

// ---- Checking ------------------------------------------------------------------------------------------------------------

class Bad extends Error {
  code: ReasonCode;
  path: string;
  constructor(code: ReasonCode, path: string, why: string) { super(`${path}: ${why}`); this.code = code; this.path = path; }
}
const bad = (code: ReasonCode, path: string, why: string): never => { throw new Bad(code, path, why); };

const WS = '[ \\t\\r\\n\\f\\v]*';
const MARKUP = new RegExp(`<${WS}/?${WS}[A-Za-z!?]`);
const ENTITY = /&#?[A-Za-z0-9_]+;/;
const SCRIPT_SCHEME = new RegExp(`(?:javascript|vbscript)${WS}:`, 'i');
const ID = /^[A-Za-z0-9_.:-]{1,64}$/;
/** Any combining mark: Mn (accents), Mc (spacing marks) and Me (enclosing marks). */
const MARK = /\p{M}/u;
/** Text that shows something: a letter, a digit, a punctuation mark or a symbol (emoji and the like). Marks, spaces and format characters alone show nothing. */
const VISIBLE = /[\p{L}\p{N}\p{P}\p{S}]/u;
const NOT_ALNUM = /[^\p{L}\p{N}]+/u;

const cpLen = (s: string): number => Array.from(s).length;

function hidden(s: string, tabOk: boolean): boolean {
  for (const ch of s) {
    const c = ch.codePointAt(0) as number;
    if (tabOk && c === 9) continue;
    for (const [lo, hi] of HIDDEN_RANGES) if (c >= lo && c <= hi) return true;
  }
  return false;
}

const isLatin = (c: number) => (c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a) || (c >= 0xc0 && c <= 0x24f && c !== 0xd7 && c !== 0xf7) || (c >= 0x1e00 && c <= 0x1eff);
const isCyrillic = (c: number) => (c >= 0x400 && c <= 0x52f) || (c >= 0x1c80 && c <= 0x1c8f) || (c >= 0x2de0 && c <= 0x2dff) || (c >= 0xa640 && c <= 0xa69f);

/** More than 4 combining marks (any category M: Mn, Mc or Me) in a row, the "zalgo" trick. */
function tooManyMarks(s: string): boolean {
  let run = 0;
  for (const ch of s) { if (MARK.test(ch)) { if (++run > LIMITS.maxMarks) return true; } else run = 0; }
  return false;
}

/** One word that mixes Latin and Cyrillic letters (the classic look-alike trick). Digits keep a word going; anything else ends it. */
function mixedScript(s: string): boolean {
  let latin = false; let cyr = false;
  for (const ch of s) {
    const c = ch.codePointAt(0) as number;
    if (isLatin(c)) latin = true;
    else if (isCyrillic(c)) cyr = true;
    else if (c >= 0x30 && c <= 0x39) continue;
    else { latin = false; cyr = false; continue; }
    if (latin && cyr) return true;
  }
  return false;
}

/** Lower case, split accents off, drop every combining mark, swap look-alikes and leet digits for letters, then cut into words of letters and digits.
 *  `runs`: each maximal stretch of one-character words in a row, joined ("P.I.N." and "P I N" both give the run "pin"; "Enter a P.I.N." gives "apin"). */
function fold(s: string): { tokens: string[]; squashed: string; runs: string[] } {
  // NFKD first (mathematical and full-width letters become plain ones, some of them upper case), THEN lower case,
  // then drop the marks, swap the look-alikes, and lower-case once more (the table is lower case already).
  let out = '';
  for (const ch of s.normalize('NFKD').toLowerCase()) {
    if (MARK.test(ch)) continue;
    out += FOLD[ch] ?? ch;
  }
  out = out.toLowerCase();
  const tokens = out.split(NOT_ALNUM).filter(Boolean);
  const runs: string[] = [];
  let run = '';
  for (const t of tokens) {
    if (Array.from(t).length === 1) run += t;
    else { if (run) runs.push(run); run = ''; }
  }
  if (run) runs.push(run);
  return { tokens, squashed: tokens.join(''), runs };
}
function secretHit(s: string): boolean {
  const f = fold(s);
  if (SECRET_WORDS.sub.some((w) => f.squashed.includes(w))) return true;
  return SECRET_WORDS.tokens.some((entry) => {
    const words = entry.split(' ');
    for (let i = 0; i + words.length <= f.tokens.length; i++) if (words.every((w, j) => f.tokens[i + j] === w)) return true;
    // spelled out with dots or spaces: the entry (spaces removed) is found ANYWHERE inside a run of one-character words, so
    // "P.I.N.", "I B A N", "Enter a P.I.N.", "Your P.I.N. (4 d)" and "C V V 3 digits" are all caught. The run is never shorter than the entry.
    const joined = words.join('');
    return f.runs.some((r) => r.includes(joined));
  });
}
const roleStartHit = (s: string): boolean => { const f = fold(s); return ROLE_START.some((w) => f.squashed.startsWith(w)) || ROLE_ANYWHERE.some((w) => f.squashed.includes(w)); };
const approvalLabelHit = (s: string): boolean => { const f = fold(s); return APPROVAL_LABEL.some((w) => f.squashed.startsWith(w) || f.tokens.some((t) => t.startsWith(w))); };

type R = Record<string, unknown>;
function rec(v: unknown, path: string, required: string[], optional: string[] = []): R {
  if (!v || typeof v !== 'object' || Array.isArray(v)) bad('not_object', path, 'must be an object');
  const o = v as R;
  for (const k of Object.keys(o)) if (!required.includes(k) && !optional.includes(k)) bad('unknown_key', path, `unknown key "${Array.from(k).slice(0, 40).join('')}"`);
  for (const k of required) if (o[k] === undefined) bad('missing_key', path, `missing "${k}"`);
  return o;
}

interface StrOpts {
  /** Longest allowed, in code points. */
  cap?: number;
  /** A blank string is fine (table cells, values). */
  empty?: boolean;
  /** Code and diff bodies: angle brackets and tabs are text. */
  raw?: boolean;
  /** A title, prompt or question: may not start with a role word. */
  title?: boolean;
  /** A button label: may not hold an approval word. */
  button?: boolean;
  /** A form field label, id or hint: may not name a secret. */
  secret?: boolean;
}
/** Free text. Order of the checks: type, length, hidden characters, combining marks, blank, markup, mixed scripts, then the word rules. */
function str(v: unknown, path: string, o: StrOpts = {}): string {
  if (typeof v !== 'string') return bad('bad_type', path, 'must be a string');
  const cap = o.cap ?? LIMITS.string;
  if (cpLen(v) > cap) bad('string_too_long', path, `longer than ${cap} characters`);
  if (hidden(v, !!o.raw) || (cap <= LIMITS.oneLine && v.includes('\n'))) bad('hidden_character', path, 'holds a hidden or direction-control character');
  if (tooManyMarks(v)) bad('too_many_marks', path, `more than ${LIMITS.maxMarks} combining marks in a row`);
  if (!o.empty && !VISIBLE.test(v)) bad('empty_string', path, 'must hold a letter, digit, punctuation mark or symbol');
  if (!o.raw) {
    if (MARKUP.test(v) || ENTITY.test(v) || SCRIPT_SCHEME.test(v)) bad('html_markup', path, 'HTML is not allowed');
    if (mixedScript(v)) bad('mixed_script', path, 'mixes Latin and Cyrillic letters in one word');
    if (o.secret && secretHit(v)) bad('secret_label', path, 'asks for a password, key or other secret');
    if (o.title && roleStartHit(v)) bad('role_word', path, 'starts with a system, admin or permission word');
    if (o.button && approvalLabelHit(v)) bad('role_word', path, 'uses an approve, allow or deny word');
  }
  return v;
}
function id(v: unknown, path: string): string {
  if (typeof v !== 'string' || !ID.test(v) || (RESERVED_IDS as readonly string[]).includes(v)) return bad('bad_id', path, 'must be an id of letters, digits, _ . : - that is not a reserved name');
  return v;
}
function arr(v: unknown, path: string, max: number, min = 1, tooMany: ReasonCode = 'list_too_long'): unknown[] {
  if (!Array.isArray(v)) return bad('bad_type', path, 'must be a list');
  if (v.length > max) bad(tooMany, path, `more than ${max} entries`);
  if (v.length < min) bad('list_too_short', path, `fewer than ${min} entries`);
  return v;
}
function num(v: unknown, path: string): number {
  if (typeof v !== 'number' || !Number.isFinite(v)) return bad('bad_number', path, 'must be a finite number');
  if (Math.abs(v) > LIMITS.numberAbs) bad('number_out_of_range', path, `larger than ${LIMITS.numberAbs} in size`);
  return v;
}
function oneOf<T extends string>(v: unknown, path: string, allowed: readonly T[]): T {
  if (typeof v !== 'string' || !allowed.includes(v as T)) return bad('bad_enum', path, `must be one of ${allowed.join(', ')}`);
  return v as T;
}
function bool(v: unknown, path: string): boolean {
  if (typeof v !== 'boolean') return bad('bad_type', path, 'must be true or false');
  return v;
}
function unique(ids: string[], path: string) {
  if (new Set(ids).size !== ids.length) bad('duplicate_id', path, 'ids must be unique');
}
function options(v: unknown, path: string, max: number, choice = false): Option[] {
  const list = arr(v, path, max, 2).map((x, i) => {
    const o = rec(x, `${path}[${i}]`, ['id', 'label'], choice ? ['description', 'recommended'] : ['description']);
    return { id: id(o.id, `${path}[${i}].id`), label: str(o.label, `${path}[${i}].label`, { cap: LIMITS.optionLabel }), ...(o.description !== undefined ? { description: str(o.description, `${path}[${i}].description`) } : {}),
      ...(o.recommended !== undefined ? { recommended: bool(o.recommended, `${path}[${i}].recommended`) } : {}) };
  });
  unique(list.map((x) => x.id), path);
  return list;
}
function pairs(v: unknown, path: string, max: number): { key: string; value: string }[] {
  return arr(v, path, max).map((x, i) => { const r = rec(x, `${path}[${i}]`, ['key', 'value']); return { key: str(r.key, `${path}[${i}].key`, { cap: LIMITS.keyLabel }), value: str(r.value, `${path}[${i}].value`, { empty: true }) }; });
}

function choices(v: unknown, path: string): ChoicesNode {
  const o = rec(v, path, ['type', 'id', 'mode', 'options'], ['prompt', 'submitLabel', 'other']);
  oneOf(o.type, `${path}.type`, ['choices']);
  const nid = id(o.id, `${path}.id`); const mode = oneOf(o.mode, `${path}.mode`, ['single', 'multi']);
  const list = options(o.options, `${path}.options`, LIMITS.options, true);
  let one = false;
  list.forEach((x, i) => { if (!x.recommended) return; if (one || mode !== 'single') bad('bad_recommended', `${path}.options[${i}].recommended`, 'only one option may be recommended, and only where one is picked'); one = true; });
  return { type: 'choices', id: nid, mode, options: list,
    ...(o.prompt !== undefined ? { prompt: str(o.prompt, `${path}.prompt`, { title: true }) } : {}),
    ...(o.submitLabel !== undefined ? { submitLabel: str(o.submitLabel, `${path}.submitLabel`, { cap: LIMITS.buttonLabel, button: true }) } : {}),
    ...(o.other !== undefined ? { other: bool(o.other, `${path}.other`) } : {}) };
}

function field(x: unknown, p: string): Field {
  const f = rec(x, p, ['id', 'kind', 'label'], ['required', 'options', 'min', 'max', 'maxLength', 'placeholder']);
  const kind = oneOf(f.kind, `${p}.kind`, ['text', 'longtext', 'number', 'select', 'checkbox', 'date'] as const);
  const fid = id(f.id, `${p}.id`);
  if (secretHit(fid)) bad('secret_label', `${p}.id`, 'asks for a password, key or other secret');
  const label = str(f.label, `${p}.label`, { cap: LIMITS.fieldLabel, secret: true });
  if (kind === 'select' ? f.options === undefined : f.options !== undefined) bad('bad_field_options', p, 'options belong to select fields only');
  if ((f.min !== undefined || f.max !== undefined) && kind !== 'number') bad('bad_field_range', p, 'min/max belong to number fields only');
  if (f.maxLength !== undefined && kind !== 'text' && kind !== 'longtext') bad('bad_field_range', p, 'maxLength belongs to text fields only');
  const min = f.min === undefined ? undefined : num(f.min, `${p}.min`);
  const max = f.max === undefined ? undefined : num(f.max, `${p}.max`);
  if (min !== undefined && max !== undefined && min > max) bad('bad_field_range', p, 'min is above max');
  let maxLength: number | undefined;
  if (f.maxLength !== undefined) {
    const cap = kind === 'longtext' ? LIMITS.longtextLength : LIMITS.textLength;
    if (typeof f.maxLength !== 'number' || !Number.isInteger(f.maxLength) || f.maxLength < 1 || f.maxLength > cap) bad('bad_field_range', `${p}.maxLength`, `must be a whole number from 1 to ${cap}`);
    maxLength = f.maxLength as number;
  }
  if (f.placeholder !== undefined && (kind === 'select' || kind === 'checkbox')) bad('bad_field_options', p, 'a hint belongs to text, number and date fields only');
  return { id: fid, kind, label,
    ...(f.required !== undefined ? { required: bool(f.required, `${p}.required`) } : {}),
    ...(f.options !== undefined ? { options: options(f.options, `${p}.options`, LIMITS.selectOptions) } : {}),
    ...(min !== undefined ? { min } : {}), ...(max !== undefined ? { max } : {}), ...(maxLength !== undefined ? { maxLength } : {}),
    ...(f.placeholder !== undefined ? { placeholder: str(f.placeholder, `${p}.placeholder`, { cap: LIMITS.placeholder, secret: true }) } : {}) };
}

function title(o: R, path: string, secret = false): { title?: string } {
  return o.title !== undefined ? { title: str(o.title, `${path}.title`, { title: true, secret }) } : {};
}

function node(v: unknown, path: string, counter: { n: number }, ids: string[], experimental: boolean): UiNode {
  if (!v || typeof v !== 'object' || Array.isArray(v)) return bad('not_object', path, 'must be an object');
  const type = (v as R).type;
  if (typeof type === 'string' && (EXPERIMENTAL_TYPES as readonly string[]).includes(type) && !experimental) return bad('experimental_component', `${path}.type`, `"${type}" is not part of card format 1`);
  if (++counter.n > LIMITS.nodes) bad('too_many_nodes', path, `more than ${LIMITS.nodes} components`);
  switch (type) {
    case 'choices': { const n = choices(v, path); ids.push(n.id); return n; }
    case 'confirm': {
      const o = rec(v, path, ['type', 'id', 'question'], ['rows', 'yesLabel', 'noLabel']);
      const n: ConfirmNode = { type: 'confirm', id: id(o.id, `${path}.id`), question: str(o.question, `${path}.question`, { title: true }),
        ...(o.rows !== undefined ? { rows: pairs(o.rows, `${path}.rows`, LIMITS.confirmRows) } : {}),
        ...(o.yesLabel !== undefined ? { yesLabel: str(o.yesLabel, `${path}.yesLabel`, { cap: LIMITS.buttonLabel, button: true }) } : {}),
        ...(o.noLabel !== undefined ? { noLabel: str(o.noLabel, `${path}.noLabel`, { cap: LIMITS.buttonLabel, button: true }) } : {}) };
      ids.push(n.id); return n;
    }
    case 'form': {
      const o = rec(v, path, ['type', 'id', 'fields'], ['title', 'submitLabel']);
      const fields = arr(o.fields, `${path}.fields`, LIMITS.fields).map((x, i) => field(x, `${path}.fields[${i}]`));
      unique(fields.map((f) => f.id), `${path}.fields`);
      const n: FormNode = { type: 'form', id: id(o.id, `${path}.id`), fields, ...title(o, path, true),
        ...(o.submitLabel !== undefined ? { submitLabel: str(o.submitLabel, `${path}.submitLabel`, { cap: LIMITS.buttonLabel, button: true }) } : {}) };
      ids.push(n.id); return n;
    }
    case 'table': {
      const o = rec(v, path, ['type', 'columns', 'rows'], ['title']);
      const columns = arr(o.columns, `${path}.columns`, LIMITS.columns).map((x, i) => {
        const p = `${path}.columns[${i}]`; const c = rec(x, p, ['id', 'label'], ['align']);
        return { id: id(c.id, `${p}.id`), label: str(c.label, `${p}.label`, { cap: LIMITS.columnLabel }), ...(c.align !== undefined ? { align: oneOf(c.align, `${p}.align`, ['left', 'right', 'center'] as const) } : {}) };
      });
      unique(columns.map((c) => c.id), `${path}.columns`);
      const rows = arr(o.rows, `${path}.rows`, LIMITS.tableRows).map((r, i) => {
        if (!Array.isArray(r)) return bad('bad_type', `${path}.rows[${i}]`, 'must be a list');
        const cells: unknown[] = r;
        if (cells.length !== columns.length) bad('row_width', `${path}.rows[${i}]`, 'a row must have one cell per column');
        return cells.map((c, j) => str(c, `${path}.rows[${i}][${j}]`, { empty: true }));
      });
      return { type: 'table', columns, rows, ...title(o, path) };
    }
    case 'chart': {
      const o = rec(v, path, ['type', 'kind', 'xLabel', 'yLabel', 'points'], ['title', 'summary', 'unit']);
      const points = arr(o.points, `${path}.points`, LIMITS.points).map((x, i) => { const p = rec(x, `${path}.points[${i}]`, ['label', 'value']); return { label: str(p.label, `${path}.points[${i}].label`, { cap: LIMITS.pointLabel }), value: num(p.value, `${path}.points[${i}].value`) }; });
      return { type: 'chart', kind: oneOf(o.kind, `${path}.kind`, ['bar', 'line']), xLabel: str(o.xLabel, `${path}.xLabel`, { cap: LIMITS.axisLabel }), yLabel: str(o.yLabel, `${path}.yLabel`, { cap: LIMITS.axisLabel }), points, ...title(o, path),
        ...(o.summary !== undefined ? { summary: str(o.summary, `${path}.summary`) } : {}), ...(o.unit !== undefined ? { unit: str(o.unit, `${path}.unit`, { cap: LIMITS.unit }) } : {}) };
    }
    case 'progress': {
      const o = rec(v, path, ['type', 'steps'], ['title']);
      const steps = arr(o.steps, `${path}.steps`, LIMITS.steps).map((x, i) => { const s = rec(x, `${path}.steps[${i}]`, ['label', 'state']); return { label: str(s.label, `${path}.steps[${i}].label`), state: oneOf(s.state, `${path}.steps[${i}].state`, ['pending', 'active', 'done', 'failed'] as const) }; });
      return { type: 'progress', steps, ...title(o, path) };
    }
    case 'keyvalue': {
      const o = rec(v, path, ['type', 'rows'], ['title']);
      return { type: 'keyvalue', rows: pairs(o.rows, `${path}.rows`, LIMITS.kvRows), ...title(o, path) };
    }
    case 'checklist': {
      const o = rec(v, path, ['type', 'id', 'items'], ['title']);
      const items = arr(o.items, `${path}.items`, LIMITS.items).map((x, i) => {
        const p = `${path}.items[${i}]`;
        const it = rec(x, p, ['id', 'label'], ['checked']);
        return { id: id(it.id, `${p}.id`), label: str(it.label, `${p}.label`), ...(it.checked !== undefined ? { checked: bool(it.checked, `${p}.checked`) } : {}) };
      });
      unique(items.map((x) => x.id), `${path}.items`);
      const n: ChecklistNode = { type: 'checklist', id: id(o.id, `${path}.id`), items, ...title(o, path) };
      ids.push(n.id); return n;
    }
    case 'diagram': {
      const o = rec(v, path, ['type', 'nodes', 'edges'], ['title', 'summary']);
      const nodes = arr(o.nodes, `${path}.nodes`, LIMITS.diagramNodes).map((x, i) => { const p = rec(x, `${path}.nodes[${i}]`, ['id', 'label']); return { id: id(p.id, `${path}.nodes[${i}].id`), label: str(p.label, `${path}.nodes[${i}].label`, { cap: LIMITS.nodeLabel }) }; });
      unique(nodes.map((x) => x.id), `${path}.nodes`);
      const known = new Set(nodes.map((x) => x.id));
      const edges = arr(o.edges, `${path}.edges`, LIMITS.diagramEdges, 0).map((x, i) => {
        const p = `${path}.edges[${i}]`;
        const e = rec(x, p, ['from', 'to'], ['label']);
        const from = id(e.from, `${p}.from`); const to = id(e.to, `${p}.to`);
        if (!known.has(from) || !known.has(to)) bad('unknown_reference', p, 'edge points at an unknown node');
        return { from, to, ...(e.label !== undefined ? { label: str(e.label, `${p}.label`, { cap: LIMITS.edgeLabel }) } : {}) };
      });
      return { type: 'diagram', nodes, edges, ...title(o, path), ...(o.summary !== undefined ? { summary: str(o.summary, `${path}.summary`) } : {}) };
    }
    case 'code': {
      const o = rec(v, path, ['type', 'text'], ['title', 'language']);
      const lang = o.language === undefined ? undefined : str(o.language, `${path}.language`, { cap: 30 });
      return { type: 'code', text: str(o.text, `${path}.text`, { raw: true, cap: LIMITS.longText }), ...title(o, path), ...(lang !== undefined ? { language: lang } : {}) };
    }
    case 'diff': {
      const o = rec(v, path, ['type', 'text'], ['title']);
      return { type: 'diff', text: str(o.text, `${path}.text`, { raw: true, cap: LIMITS.longText }), ...title(o, path) };
    }
    case 'explainer': {
      const o = rec(v, path, ['type', 'heading', 'blocks'], ['tryIt']);
      const blocks = arr(o.blocks, `${path}.blocks`, LIMITS.blocks).map((b, i) => str(b, `${path}.blocks[${i}]`, { cap: LIMITS.longText }));
      let tryIt: ChoicesNode | undefined;
      if (o.tryIt !== undefined) { if (++counter.n > LIMITS.nodes) bad('too_many_nodes', path, `more than ${LIMITS.nodes} components`); tryIt = choices(o.tryIt, `${path}.tryIt`); ids.push(tryIt.id); }
      return { type: 'explainer', heading: str(o.heading, `${path}.heading`, { title: true }), blocks, ...(tryIt ? { tryIt } : {}) };
    }
    default: return bad('unknown_component', `${path}.type`, `unknown component "${Array.from(String(type)).slice(0, 30).join('')}"`);
  }
}

const utf8Length = (s: string): number => { let n = 0; for (const ch of s) { const c = ch.codePointAt(0) as number; n += c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4; } return n; };

/** True when `v` nests objects or arrays deeper than `max` levels (the value itself is level 1). It walks a list instead of calling itself, so no input can overflow the stack, and a value that holds itself counts as too deep. */
function nestsDeeperThan(v: unknown, max: number): boolean {
  const todo: [unknown, number][] = [[v, 1]];
  while (todo.length > 0) {
    const [x, level] = todo.pop() as [unknown, number];
    if (x === null || typeof x !== 'object') continue;
    if (level > max) return true;
    for (const k of Object.keys(x)) todo.push([(x as R)[k], level + 1]);
  }
  return false;
}

/** A thrown error while checking is never "fine": a stack overflow means the input is nested too deep, anything else is refused as unreadable. */
const failed = (e: unknown): ValidateResult => (e instanceof RangeError
  ? { ok: false, reason: 'spec: nested too deeply', code: 'too_deep', path: 'spec' }
  : { ok: false, reason: 'spec: could not be read', code: 'bad_json', path: 'spec' });

/** Validate an untrusted card (a parsed JSON value). Never throws. The server's validator does the same checks in the same order. */
export function validateSpec(input: unknown, opts: ValidateOptions = {}): ValidateResult {
  try {
    if (nestsDeeperThan(input, LIMITS.depth)) bad('too_deep', 'spec', `nested more than ${LIMITS.depth} levels deep`);
    if (!input || typeof input !== 'object' || Array.isArray(input)) bad('not_object', 'spec', 'must be an object');
    if (utf8Length(JSON.stringify(input)) > LIMITS.bytes) bad('too_large', 'spec', `larger than ${LIMITS.bytes} bytes`);
    const o = rec(input, 'spec', ['v'], ['root', 'nodes', 'fallback']);
    if (o.v !== SPEC_VERSION) bad('bad_version', 'spec.v', `unsupported version (expected ${SPEC_VERSION})`);
    if ((o.root === undefined) === (o.nodes === undefined)) bad('root_or_nodes', 'spec', 'give exactly one of "root" or "nodes"');
    const counter = { n: 0 }; const ids: string[] = [];
    const raw = o.root !== undefined ? [o.root] : arr(o.nodes, 'spec.nodes', LIMITS.nodes, 1, 'too_many_nodes');
    const nodes = raw.map((n, i) => node(n, o.root !== undefined ? 'spec.root' : `spec.nodes[${i}]`, counter, ids, !!opts.experimental));
    unique(ids, 'spec');
    const fallback = o.fallback === undefined ? undefined : str(o.fallback, 'spec.fallback', { cap: LIMITS.fallback });
    return { ok: true, spec: { v: 1, nodes, ...(fallback !== undefined ? { fallback } : {}) } };
  } catch (e) {
    return e instanceof Bad ? { ok: false, reason: e.message, code: e.code, path: e.path } : e instanceof RangeError ? failed(e) : { ok: false, reason: 'invalid spec', code: 'bad_type', path: 'spec' };
  }
}

interface Frame { arr: boolean; path: string; seen: Set<string>; key: string; n: number; wantKey: boolean }

/**
 * Walks JSON text that is already known to be valid and reports (a) whether it nests deeper than LIMITS.depth and (b) the
 * first key given twice in one object, as a path ("spec.root"). It uses a list of open objects instead of calling itself,
 * so a deeply nested text cannot overflow the stack, and it stops as soon as the depth limit is passed.
 */
/** The keys a path may name. Any other key is the model's own text, so a path shows it as `?` (the server does the same). */
const PATH_KEYS = new Set('v root nodes fallback type id mode options label description recommended prompt submitLabel other question rows key value yesLabel noLabel title fields kind required min max maxLength placeholder columns align points xLabel yLabel unit summary steps state items checked edges from to text heading blocks tryIt'.split(' '));
function scanText(text: string): { tooDeep: boolean; dup: string | null } {
  const open: Frame[] = [];
  let dup: string | null = null;
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    const top = open[open.length - 1];
    if (c === ' ' || c === '\t' || c === '\n' || c === '\r' || c === ':') { i++; continue; }
    if (c === '{' || c === '[') {
      if (open.length + 1 > LIMITS.depth) return { tooDeep: true, dup: null };
      const path = top ? (top.arr ? `${top.path}[${top.n}]` : `${top.path}.${PATH_KEYS.has(top.key) ? top.key : '?'}`) : 'spec';
      open.push({ arr: c === '[', path, seen: new Set<string>(), key: '', n: 0, wantKey: c === '{' });
      i++; continue;
    }
    if (c === '}' || c === ']') { open.pop(); i++; continue; }
    if (c === ',') { if (top) { if (top.arr) top.n++; else top.wantKey = true; } i++; continue; }
    if (c === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"') j += text[j] === '\\' ? 2 : 1;
      if (top && !top.arr && top.wantKey) {
        const k = JSON.parse(text.slice(i, j + 1)) as string; // the same decoding JSON.parse uses, so "a" and "\u0061" are one key
        if (top.seen.has(k) && dup === null) dup = top.path;
        top.seen.add(k); top.key = k; top.wantKey = false;
      }
      i = j + 1; continue;
    }
    const from = i; // a number, true, false or null
    while (i < text.length && !',}] \t\n\r:'.includes(text[i])) i++;
    if (i === from) i++;
  }
  return { tooDeep: false, dup };
}

/**
 * Validate a card given as JSON TEXT. Same as validateSpec, plus the checks that only the raw text allows. In this order:
 * the text is over 16384 bytes (`too_large`, before anything is parsed); it is not valid JSON (`bad_json`); it nests deeper
 * than 32 levels (`too_deep`); a key is given twice in one object (`duplicate_key`, because JSON.parse would silently keep
 * the last one). Then every check of validateSpec. A scan that fails for any reason refuses the card; it never accepts it.
 * Anyone who already holds a parsed object cannot see duplicates, so the server must run these checks on the raw request text.
 */
export function validateSpecText(text: string, opts: ValidateOptions = {}): ValidateResult {
  if (typeof text !== 'string') return { ok: false, reason: 'spec: not valid JSON', code: 'bad_json', path: 'spec' };
  if (utf8Length(text) > LIMITS.bytes) return { ok: false, reason: `spec: larger than ${LIMITS.bytes} bytes`, code: 'too_large', path: 'spec' };
  let parsed: unknown;
  try { parsed = JSON.parse(text); } catch (e) { return e instanceof RangeError ? failed(e) : { ok: false, reason: 'spec: not valid JSON', code: 'bad_json', path: 'spec' }; }
  let scan: { tooDeep: boolean; dup: string | null };
  try { scan = scanText(text); } catch (e) { return failed(e); }
  if (scan.tooDeep) return { ok: false, reason: `spec: nested more than ${LIMITS.depth} levels deep`, code: 'too_deep', path: 'spec' };
  if (scan.dup !== null) return { ok: false, reason: `${scan.dup}: a key is given twice`, code: 'duplicate_key', path: scan.dup };
  return validateSpec(parsed, opts);
}

/** Whether a validated card spec contains an interactive question (`choices`, `confirm`, `form`, or `explainer` with `tryIt`). */
export function asksQuestion(spec: UiSpec): boolean {
  return spec.nodes.some((n) => n.type === 'choices' || n.type === 'confirm' || n.type === 'form' || (n.type === 'explainer' && !!n.tryIt));
}

/** Whether an untrusted card spec validates as a card with an interactive question. Invalid specs and display-only cards return false. */
export function specAsksQuestion(input: unknown): boolean {
  const result = validateSpec(input);
  return result.ok && asksQuestion(result.spec);
}
