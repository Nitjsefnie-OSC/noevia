# Generative UI cards, format 1: rules and shared fixtures

This folder is the shared test corpus for the card validator. The web client (`src/v2/genui/schema.ts`) and the server (Rust, planned as `genui-spec`) must give the **same verdict, the same reason code and the same path** for every file here. The plan is `agents/plans/2026-12-01-web-generative-ui-in-chat.md` (§3, §7, §10). The Backend copies this folder into `noevia-rs/contracts/genui/` and runs it as a differential test.

Nothing here depends on a programming language: the cards are JSON, the refusals are structural rules, Unicode code-point ranges and plain word lists.

## Files

| Path | What it is |
|---|---|
| `valid/NNN-name.json` | A card that must be accepted. |
| `invalid/NNN-name.json` | A card that must be refused, with the reason code and the path. |
| `answers/NNN-name.json` | A card and a person's answer to it, with the words the model reads (`said`, and `asked` when the part had a question; `parts` with one of each per question when there are several) or the refusal. 001 to 099 are taken, 101 and up are refused. Only the server checks answers; the web tests send the same answers from the drawn card. |
| `words.json` | The shared data: hidden code-point ranges, the folding table and the word lists. The Rust validator should read this file as it is (for example with `include_str!`). It also lists the reserved ids and the "anywhere" role words. |

Every fixture file is one JSON object:

```json
{
  "description": "What this case shows, in one sentence.",
  "spec": { "v": 1, "root": { "…": "…" } },
  "expect": { "valid": false, "code": "secret_label", "path": "spec.root.fields[0].label" },
  "preview": { "valid": true }
}
```

- `spec` is the card exactly as the model would send it. It may be any JSON value (one case uses `null`).
- A case that needs the **raw JSON text** (a key given twice in one object, which a parsed object cannot show; the size of the raw text; text that is not JSON at all) has `spec_text` (a string holding the text) **instead of** `spec`. Give the validator that text, not a parsed value: it runs the text checks of "Order of the checks" first. A `spec_text` is valid JSON, except in the `bad_json` cases.
- `expect` is `{ "valid": true }` for `valid/` and `{ "valid": false, "code": …, "path": … }` for `invalid/`. The code is one of the reason codes below. The path names the part that failed: `spec` for the whole card, then `.root` or `.nodes[i]`, then `.key` and `[index]` steps, for example `spec.root.rows[0][0]`.
- `preview` is optional and is **for the web client only**: it says what the web preview answers when the experimental component types are switched on. The server ignores it.
- Invisible characters are written as `\uXXXX` escapes, so that they show up in a review. A character outside the basic plane is a surrogate pair of escapes.
- Each case holds **exactly one fault**. When a card has two faults, which of the two is reported is not part of the contract. The one-fault verdicts are.

This folder holds **200 cases (35 valid, 165 invalid)** and **20 answers**. Files are static. To add a case, add a file with the next number. Names are lower-case words with dashes. Use only synthetic model names (for example `Synthetic-Chat-A`), never real ones.

## Unicode version

Everything that depends on Unicode data (NFKD, lower-casing, the mark category `M`, and the classes `\p{L}`, `\p{N}`, `\p{P}` and `\p{S}`) is pinned to **Unicode 17.0** (Node 22.23 with ICU 78.3, which is what the web tests run on). A Rust implementation must use tables for the same version (for example a recent `unicode-normalization`, `unicode-general-category` or `icu` release) and must re-run these fixtures whenever either side moves to a newer Unicode.

## What a card is

`{ "v": 1, "root": <node> }` or `{ "v": 1, "nodes": [<node>, …] }`, with an optional top-level `"fallback"` (plain text for old clients, written by the server). Exactly one of `root` and `nodes`. Unknown keys are refused at every level (`unknown_key`), and a missing required key is `missing_key`.

Format 1 has nine component types. Three more (`code`, `diff`, `explainer`) are **experimental**: only the web preview draws them, and a v1 validator answers `experimental_component` for them. Any other `type`, including the old `approval`, is `unknown_component`.

| `type` | Required | Optional | Caps |
|---|---|---|---|
| `choices` | `id`, `mode` (`single`\|`multi`), `options` | `prompt`, `submitLabel`, `other` (boolean) | 2 to 8 options; option `label` ≤ 80, `description` ≤ 500, `recommended` (boolean); `submitLabel` ≤ 30 |
| `confirm` | `id`, `question` | `rows`, `yesLabel`, `noLabel` | 1 to 8 rows (`key` ≤ 80, `value` ≤ 500, may be empty); labels ≤ 30 |
| `form` | `id`, `fields` | `title`, `submitLabel` | 1 to 8 fields; see below |
| `table` | `columns`, `rows` | `title` | 1 to 6 columns (`id`, `label` ≤ 80, optional `align` of `left`\|`right`\|`center`); 1 to 30 rows, each with exactly one cell per column; a cell may be empty |
| `chart` | `kind` (`bar`\|`line`), `xLabel`, `yLabel`, `points` | `title`, `summary`, `unit` | 1 to 40 points (`label` ≤ 80, finite `value`); axis labels ≤ 80; `unit` ≤ 20 |
| `progress` | `steps` | `title` | 1 to 12 steps (`label`, `state` of `pending`\|`active`\|`done`\|`failed`) |
| `keyvalue` | `rows` | `title` | 1 to 16 rows (`key` ≤ 80, `value` ≤ 500, may be empty) |
| `checklist` | `id`, `items` | `title` | 1 to 30 rows (`id`, `label` ≤ 500, optional `checked` boolean). It asks nothing: ticks stay on the person's device and no answer to it is taken |
| `diagram` | `nodes`, `edges` | `title`, `summary` | 1 to 20 boxes (`id`, `label` ≤ 80); 0 to 40 arrows (`from`, `to`, optional `label` ≤ 30), each between boxes of this diagram. No look, no address: the app draws it |

**Recommended.** At most one option of a `choices` part has `recommended: true`, and only with `mode: "single"`; anything else is `bad_recommended` at the first option that breaks the rule (`spec.root.options[2].recommended`). It is shown first, with the word "Recommended". That is display only: the ids, the saved card and the order in the plain text stay as sent. `false` says nothing. A form's `select` options have no such key.

**Something else.** `other: true` on a `choices` part adds a last row where the person writes their own answer. The row's words are the app's, never the model's, so `other` is a flag and not a text. It is not counted among the 8 options.

**Several questions.** Two or more `choices` parts in one card share one Send and are answered in one message (see "Answers").

A form field has `id`, `kind` (`text`, `longtext`, `number`, `select`, `checkbox`, `date`; there is **no** password kind) and `label` (≤ 80), and optionally `required` (boolean), `options`, `min`, `max`, `maxLength`, `placeholder` (≤ 100). `options` belong to `select` only (2 to 12 of them) and are required there. `min` and `max` belong to `number` only, must be finite, and `min` may not be above `max`. `maxLength` belongs to `text` (1 to 200) and `longtext` (1 to 2000) and must be a whole number. `placeholder` is not allowed on `select` and `checkbox`. Field ids are unique within the form.

Ids (`id` of a node, option, field or column) match `^[A-Za-z0-9_.:-]{1,64}$` and are **not one of the reserved names** in `words.json` (`reserved_ids`: every property name an ordinary object has, `__proto__`, `constructor`, `toString`, `valueOf`, `hasOwnProperty` … and `prototype`). A refused id is `bad_id`, so no id can ever collide with a map the renderer keeps by id. Ids of nodes that have an id (`choices`, `confirm`, `form`) must be unique across the whole card. Option ids are unique within their list, column ids within their table.

## Limits for the whole card

- At most **6 parts** in `nodes` (`too_many_nodes`; an empty list is `list_too_short`).
- At most **16384 bytes**, checked twice (`too_large`, path `spec`): first on the **raw text** when the card arrives as text (its UTF-8 length, white space included, before it is parsed or scanned), then on the **compact JSON** of the parsed card (no spaces, keys in the order given, whole numbers without a fraction). The fixtures with floating-point numbers avoid the second check; do not add any to size cases.
- At most **32 levels of nesting**: `{` and `[` inside each other, the card itself being level 1 (`too_deep`, path `spec`). A real card is under 8 deep. The check never calls itself recursively, so no input can overflow the stack; a validator that cannot finish its scan must **refuse** the card, never accept it.
- A number (chart value, field `min`, field `max`) is finite and at most **1e15** in size: more is `number_out_of_range` (not finite is `bad_number`). Compare numerically (the fixtures use whole numbers, so 1000000000000000 is valid and 1000000000000001 is not).
- Every free text is at most **500 characters** unless a type says otherwise (`string_too_long`). The fallback is at most **4000**. **Characters are Unicode code points**, not bytes and not UTF-16 units.

## Text rules

Every free text (labels, titles, prompts, questions, cells, values, hints and the fallback) is checked in this order. The first rule that fails gives the reason.

1. It is a string (`bad_type`).
2. Its length in code points is within the cap (`string_too_long`).
3. It holds no hidden character (`hidden_character`): no code point inside the `hidden_ranges` of `words.json`. The ranges cover control characters (except the line feed, which is allowed), the soft hyphen, the Arabic and Syriac format characters (U+0600–0605, U+06DD, U+070F, U+0890–0891, U+08E2), zero-width characters and joiners, bidi marks, embeddings, overrides and isolates (U+200E/F, U+202A–202E, U+2066–2069), the line and paragraph separators, invisible fillers (braille blank, Hangul filler), the byte-order mark, Kaithi and Egyptian-hieroglyph format characters (U+110BD, U+110CD, U+13430–1343F), the invisible musical symbols (U+1D159 null notehead, U+1D173–1D17A beam and tie controls), private use, surrogates, non-characters, the specials block and tag characters. **A short text is one line:** where the cap is 100 characters or less (labels, keys, button text, units, hints) the line feed is a hidden character too, because a button shows it as a space while the model reads a second line. A no-break space (U+00A0, U+202F) and the emoji variation selector (U+FE0F) are **allowed**.
4. It has no more than 4 combining marks in a row (`too_many_marks`, the stacked "zalgo" trick). A combining mark is any code point of Unicode category **M**: `Mn` (accents), `Mc` (spacing marks) and `Me` (enclosing marks such as U+20DD). Counted on the text as given, before any folding.
5. It is not blank (`empty_string`), unless the place allows an empty text (table cells, row values). Blank means **no code point shows anything**: not one code point of category `L`, `N`, `P` or `S` (letter, digit, punctuation or symbol). Spaces, marks, format characters and the like alone are blank.
6. It holds no markup (`html_markup`): a `<` followed by optional ASCII white space, an optional `/`, optional white space and then an ASCII letter, `!` or `?`; or an entity (`&`, an optional `#`, one or more ASCII letters, digits or `_`, then `;`); or the word `javascript` or `vbscript` (any case), optional ASCII white space and a `:`. Web addresses are fine: they stay plain text and are never linked.
7. It has no word that mixes Latin and Cyrillic letters (`mixed_script`). Letters of the Latin ranges (U+0041–005A, 0061–007A, 00C0–024F except 00D7 and 00F7, 1E00–1EFF) and the Cyrillic ranges (U+0400–052F, 1C80–1C8F, 2DE0–2DFF, A640–A69F) in one word; ASCII digits keep a word going, any other code point ends it.
8. The word rules below, where the place asks for them.

Code and diff bodies of the experimental types are raw text: they skip the blank, markup, mixed-script and word rules and may hold tabs, but still obey rules 1 to 4.

### Word rules (secrets, roles, approvals)

The rules look at a **folded** form of the text:

The order matters. Mathematical and full-width letters have no lower-case form of their own: NFKD turns them into plain letters, and some of those are **capitals**. So the text is decomposed **before** it is lower-cased:

1. Decompose it: **NFKD** (compatibility decomposition). Mathematical bold/italic/script letters, full-width letters and ligatures become plain letters, some of them capitals.
2. **Lower-case** it (the full Unicode mapping).
3. Drop every code point of category `M` (`Mn`, `Mc` and `Me`: accents and all other combining marks).
4. Replace each code point that is a key of `fold` in `words.json` by its value (for example `ß`→`ss`, `ø`→`o`, Cyrillic `а`→`a`, Greek `ρ`→`p`, Latin `ɑ`→`a`, small capitals `ᴘ`→`p`, Armenian `օ`→`o`, and the digits `0 1 3 4 5 7` and the signs `@ $` for the letters they imitate).
5. **Lower-case again** (the table is lower case already; this keeps the result lower case whatever the table says).
6. Cut the result into **words**: maximal runs of Unicode letters and digits. The **squashed** form is the words joined with nothing between them. A **spelled-out run** is a **maximal** sequence of words that each hold exactly one code point (a letter or a digit), with nothing but dots, spaces and other punctuation between them. The run is those code points joined with nothing between them: "P.I.N." and "P I N" give the run `pin`; "I B A N" gives `iban`; "Enter a P.I.N." gives `apin` (the word "Enter" has more than one code point, so it ends the run before it, and the one-letter word "a" belongs to the run); "Your P.I.N. (4 d)" gives `pin4d`; "C V V 3 digits" gives `cvv3`. A word of two or more code points ends a run, and a new run starts after it. A text can hold several runs; each is checked on its own.

Then:

- **`secret_label`** (a form field's `id`, `label` and `placeholder`): refused if the squashed text contains any `secret.sub` entry, or if the words contain any `secret.tokens` entry (a single word, or several words in a row when the entry has spaces), or if **any `secret.tokens` entry with its spaces removed occurs as a substring of a spelled-out run** (the run must be at least as long as the entry, so it is never shorter). "P.I.N.", "I B A N", "Enter a P.I.N.", "I am a P I N", "Your P.I.N. (4 d)", "C.V.V (3)", "C V V 3 digits", "S.E.C.R.E.T key", "O T P code" and "I B A N number" are refused. "Size S M L", "Option A B C", "I B M", "Vitamin B I N", "Rating 1 2 3 4 5", "X Y Z", "Send to Ken" and "Pi n" are not: their runs (`sml`, `abc`, `ibm`, `bin`, `i2eas` (the digits 1, 3, 4 and 5 are folded to the letters i, e, a and s first), `xyz`) hold no entry, "Send to Ken" has no run at all (every word has more than one letter), and in "Pi n" the only run is the single letter `n`. Only runs of one-character words count: the entry has to be found **inside** such a run, never across a longer word. The `secret.sub` entries need no run, because they are looked for in the squashed text, which already joins every word. (The substring rule means a run that merely contains the letters, such as "S P I N" or "A P I N T", is refused too; that is accepted on purpose, because a false refusal costs one rewritten label and a missed secret costs more. Every `secret.tokens` entry was checked against every valid fixture run.) The lists cover password, passcode, PIN, token, API key, secret, IBAN, card number, CVV and social-security number in en, de, es, fr, it, nb, nl, pt and sv. Whole-word entries are used where a loose match would catch ordinary words ("Pinned items", "Secretary", "Passenger"). The plural "tokens" is deliberately **not** listed: it is a count, as in "Max tokens".
- **`secret_label` also covers a form's own `title`**, since a title can ask for the secret in a sentence ("Enter your password").
- **`role_word`, title kind** (every `title`, a `choices` `prompt`, a `confirm` `question`, an `explainer` `heading`): refused if the squashed text **starts with** any `role_start` entry (system, admin, noevia, security, permission, approval, authorization, **assistant** and their translations), or **contains anywhere** any `role_anywhere` entry (**approval** and its translations).
- **`role_word`, button kind** (`yesLabel`, `noLabel` and the `submitLabel` of `choices` and `form`): refused if any word, or the squashed text, **starts with** any `approval_label` entry (approve, allow, deny, grant, authorize, permit, consent, **accept** and their translations: akzept, acept, accett, aksept, aceit …). A confirm card must never look like a tool approval. Option labels are not checked: they are the person's own choice of words.

**What these lists are and are not.** They are defence in depth. A model can always spell a secret in a way no list knows. The real protections are elsewhere: the fixed note "Don't enter passwords or keys here" on every form (plan W2), the fact that an answer is an ordinary chat turn that goes through the server's sensitive-content routing, and that there is no password field kind. Spelled-out runs catch dots and spaces between single letters only; "PI N" or "P IN" are not caught, because matching windows of ordinary words would refuse text such as "Send to Ken". Do not widen the lists to chase every trick; add a word when a real case shows up, with a fixture.

## Reason codes

| Code | Meaning |
|---|---|
| `not_object` | A place that must hold a JSON object holds something else (the whole card, a node, a row object). |
| `unknown_key` | An object has a key the format does not know. |
| `missing_key` | A required key is missing. |
| `bad_type` | A value has the wrong JSON type (not a string, not a list, not a boolean). |
| `bad_version` | `v` is not `1`. |
| `root_or_nodes` | Not exactly one of `root` and `nodes`. |
| `unknown_component` | The `type` is not one of the twelve names (this includes the old `approval`). |
| `experimental_component` | The `type` is one of the three experimental ones, and the validator is in v1 mode. |
| `too_many_nodes` | More than 6 parts. |
| `too_large` | More than 16384 bytes: of raw text (when the card arrives as text), or of compact JSON. |
| `string_too_long` | A text is over its cap, counted in code points. |
| `empty_string` | A text that must not be blank is blank. |
| `html_markup` | HTML, an entity or a script address. |
| `hidden_character` | A code point from the hidden ranges. |
| `mixed_script` | A word mixing Latin and Cyrillic letters. |
| `bad_id` | An id that does not match the id pattern, or is a reserved name. |
| `duplicate_id` | Two ids that must differ are the same. |
| `list_too_long` | A list is over its cap. |
| `list_too_short` | A list is under its minimum. |
| `bad_number` | A number is not a number, or not finite. |
| `bad_enum` | A value is not one of the allowed words (including the field kind `password`). |
| `secret_label` | A form field asks for a secret. |
| `role_word` | A title starts with a system, admin or permission word, or a button says approve, allow or deny. |
| `bad_field_options` | `options` on a field that is not a `select`, none on a `select`, or a `placeholder` on a `select` or `checkbox`. |
| `bad_field_range` | `min` or `max` on a field that is not a `number`, `min` above `max`, or a `maxLength` that is not allowed or out of range. |
| `unknown_reference` | A diagram arrow names a box that is not there. |
| `row_width` | A table row does not have one cell per column. |
| `duplicate_key` | A key is given twice in one JSON object (only when the card is given as JSON text). |
| `bad_json` | The text is not valid JSON (only when the card is given as JSON text). |
| `too_many_marks` | More than 4 combining marks (category `M`) in a row. |
| `too_deep` | Objects and lists nested more than 32 levels deep. |
| `number_out_of_range` | A number is more than 1e15 in size. |
| `bad_recommended` | More than one recommended option in a `choices` part, or one where several may be picked. |

## Order of the checks

When a card has one fault, this order does not matter. It is written down so that two validators agree on cards with several faults too, and so a reader knows what the web code does.

The server receives the card as **text**, so its checks start with the text. A validator that is handed an already parsed value starts at step 3 (the nesting check) and has no steps 1, 2 and 4.

1. *(text only)* The raw text must not be over 16384 bytes (`too_large`, path `spec`). This runs before the text is parsed or scanned, so nothing deeply nested or huge is ever walked.
2. *(text only)* The text must be valid JSON (`bad_json`). A parser that gives up (for example on deep nesting) refuses; it never lets the card through.
3. The value must not nest deeper than 32 levels (`too_deep`). In text, measured by counting open `{` and `[` outside strings.
4. *(text only)* No object may give a key twice (`duplicate_key`; the path is the object that holds it, and when there are several, the first one in document order).
5. The card must be an object (`not_object`).
6. Its compact JSON must not be over 16384 bytes (`too_large`).
7. `unknown_key`, then `missing_key`, on the top level (`v`, `root`, `nodes`, `fallback`).
8. `v` must be 1 (`bad_version`). Then exactly one of `root` and `nodes` (`root_or_nodes`).
9. The nodes, in document order, each one fully before the next (`nodes` itself first: it must be a list, at most 6 long = `too_many_nodes`, not empty = `list_too_short`). For every node: `type` (`unknown_component` or `experimental_component`), then the part count, then the node's own order below.
10. Node ids must be unique across the card (`duplicate_id`, path `spec`).
11. The `fallback`, if there is one.

So `bad_json`, `too_deep` and `duplicate_key` all come **before** `not_object` and the compact `too_large`, and the raw-text `too_large` comes before everything.

Inside a node, after `unknown_key` and `missing_key`:

| Node | What is checked, in this order |
|---|---|
| `choices` | `type`, `id`, `mode`, `options` (the list; then for each option `id`, `label`, `description`, `recommended`; then unique option ids; then `bad_recommended`), `prompt`, `submitLabel`, `other` |
| `confirm` | `id`, `question`, `rows` (the list; each row's `key`, `value`), `yesLabel`, `noLabel` |
| `form` | `fields` first (the list; then for each field: `kind`, `id`, `label`, then the kind rules: options, min/max, maxLength, placeholder; then `min`, `max`, `maxLength`; then `required`, the `options` contents and the `placeholder` text), then unique field ids, **then the form's own `id`**, then `title`, then `submitLabel` |
| `table` | `columns` (the list; each column's `id`, `label`, `align`; then unique column ids), `rows` (the list; each row must be a list, then `row_width`, then each cell), `title` |
| `chart` | `points` (the list; each point's `label`, `value`), then `kind`, `xLabel`, `yLabel`, `title`, `summary`, `unit` |
| `progress` | `steps` (the list; each step's `label`, `state`), `title` |
| `keyvalue` | `rows` (the list; each row's `key`, `value`), `title` |
| `checklist` | `items` (the list; each row's `id`, `label`, `checked`; then unique row ids), then the checklist's own `id`, `title` |
| `diagram` | `nodes` (the list; each box's `id`, `label`; then unique ids), `edges` (the list; for each arrow `from`, `to`, then `unknown_reference` at the arrow, then `label`), `title`, `summary` |

Inside one text, the order is the list under "Text rules". Message wording is not part of the contract. Only `valid`, `code` and `path` are.

## Answers

An answer is `{uiId, nodeId, event, value}` beside the text of the person's next message. The server checks it against the card it stored, never against what the client says the card was.

| Card | `nodeId` | `event` | `value` |
|---|---|---|---|
| one `choices` part | the part | `choice` | `{selected: [optionId, …], other?: text}` |
| two or more `choices` parts | the first of them | `choices` | `{<partId>: {selected: […], other?: text}, …}`, **every** `choices` part of the card |
| `confirm` | the part | `yes` or `no` | `{}` |
| `form` | the part | `submit` | `{<fieldId>: value, …}` |

- `selected` is always there and may be empty only when `other` is given. A single choice has exactly one answer: one id **or** `other`. A multiple choice has one or more ids, `other`, or both. No id twice.
- `other` is allowed only where the part has `other: true` (else `unknown_key`). It is text (`bad_type`), not blank (`empty_string`; U+FEFF alone is blank too), at most **200 code points** (`string_too_long`).
- `choice` on a card with several `choices` parts, and `choices` on a card with one, are `bad_enum` at `answer.event`. A part left out is `missing_key`.
- A `confirm` or a `form` beside the questions is answered by its own button. A card is answered once, whichever part it was.
- A path starts at `answer` and names a part or a field by its **place** in the card (`answer.value[1].selected`), never by its id: a refusal repeats nothing from the card or the answer.
- What the model reads is written by the server: `Picked: <labels>`, and for `other` `something else, in their own words: <text>`. The part's own question stands beside the answer. With several questions they are numbered, and each question and each answer to it is given on its own. A form is told field by field, each label and each value on its own. Every question, every label and every answer is its own JSON-quoted string, handed over as data: the person's text cannot close the quote, and a question, which may hold line breaks, cannot pass for something the person said.
- The message shown and saved as the person's own holds their answers alone, one line per question. The question text is never in it.
- An answer never allows a tool.

## Duplicate keys

A JSON object that gives the same key twice (`{"rows": […], "rows": […]}`) is **refused** (`duplicate_key`, path = the object that holds it). Most JSON readers silently keep the last one, which would let a card show one thing to a checker and another to a renderer. A validator that is handed an already parsed value cannot see duplicates, so the check belongs on the raw request text: the web client has `validateSpecText(text)` and the server must run the equivalent on the bytes it receives, before it parses them into a value. **Keys are compared as unescaped strings.** The key `"title"`, the key `"t\u0069tle"` (an escaped letter), `"tit\u006ce"` and `"tit\u006Ce"` (the same escape in two cases of the hex digit), `"a/b"` and `"a\/b"` (escaped slash), and a character outside the basic plane written as a surrogate pair (`"\ud83d\ude00"` and `"\uD83D\uDE00"`) are each **one key** after the JSON escapes are decoded. A scanner must decode every key (all JSON escapes, with surrogate pairs joined) **before** it compares; comparing the raw bytes between the quotes accepts the escaped duplicates, which is a hole. The path of a nested duplicate is the object that holds the repeated key, with the keys in the path unescaped too and any key the format does not know written as `?` (a path never repeats the model's own text), for example `spec.root.fields[0]` for a field that gives `label` twice, or `spec.nodes[1].fields[0]` in the second part of `nodes`. When there are several, the one reported is the one whose **repeated (second) key comes first in the text**. A fixture with a duplicate is given as `spec_text`. The scan that finds duplicates must not recurse, must stop at 32 levels of nesting, and must refuse (never accept) when it cannot finish: the 18 KB `spec_text` fixture that hides a 9000-level value behind a repeated key is the case that was once accepted when the scan crashed.

## Known limits

These are known, accepted and written down, so nobody is surprised by them later.

- **Burmese stacks reach exactly 4 combining marks.** Some Burmese words have 4 combining marks in a row, which is exactly the limit (more than 4 is refused), so they pass. A longer stack is refused. Burmese is not one of the nine app languages (en, de, es, fr, it, nb, nl, pt, sv); the limit stays at 4 and is not raised for it.
- **The zero-width joiner U+200D and the zero-width non-joiner U+200C are hidden characters.** So text that needs them is refused as `hidden_character`: emoji sequences joined by U+200D (for example a woman technologist with a skin tone, `\ud83d\udc69\ud83c\udffd\u200d\ud83d\udcbb`, and the family and flag sequences), and Persian text that uses U+200C (the half-space) inside a word. The ranges stay: invisible joiners are a known way to hide text and to split a word so a word list misses it. A card that needs such text has to use the single-character emoji, or write the Persian word with an ordinary space.

## What is deliberately not in here

- Rendering and the fixed card chrome.
- The experimental types' own fixtures: the web preview has tests of its own for them. Only the refusal in v1 mode is shared (`experimental-code`).
- Values that JSON cannot carry (`NaN`, infinities) and lone surrogates: a Rust JSON reader refuses them before the validator runs. (The web tests still check `NaN` and infinities directly, because a JavaScript caller can hand them in.)
- The fixed form note, `dir="auto"`, the reduced-motion spinner and the other rendering rules: plan W2.
