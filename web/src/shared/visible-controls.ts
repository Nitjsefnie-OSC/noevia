// Text shown on the approval card must read exactly as it will act (#648). Unicode bidi embedding,
// override and isolate controls (U+202A–U+202E, U+2066–U+2069) and the direction marks
// (U+200E, U+200F) are invisible but reorder what follows, so a file name carrying one could make
// `notes.md` display as something else, or make the path read in a different order. They are
// shown as visible escapes, e.g. `<U+202E>`, wherever the card prints a name, path or argument.
// The same goes for signs that cannot be seen at all: zero-width spaces and joiners, soft hyphens, fillers, tag characters, control characters (escape, backspace), the empty braille
// pattern, variation selectors. Where they belong to the writing (a joiner or a selector in an emoji, a non-joiner between Arabic letters, a selector after a Han sign) they stay.
// A tab and a line break are writing; a carriage return is marked where code is shown (CodeLines.tsx).
const DIRECTION_CONTROLS = /[\u200E\u200F\u202A-\u202E\u2066-\u2069\u00AD\u034F\u061C\u115F\u1160\u17B4\u17B5\u180E\u200B\u2060-\u2065\u206A-\u206F\u3164\uFEFF\uFFA0\u{E0000}-\u{E007F}\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F-\u009F\u2028\u2029\u2800\u180B-\u180D\u180F\uFE00-\uFE0D]|(?<![\p{Extended_Pictographic}\p{Emoji_Modifier}])[\uFE0E\uFE0F](?!\u20E3)|(?<!\p{Script=Han})[\u{E0100}-\u{E01EF}]|(?<![\p{Extended_Pictographic}\p{Emoji_Modifier}\uFE0F])\u200D|\u200D(?!\p{Extended_Pictographic})|(?<!\p{Script=Arabic})\u200C|\u200C(?!\p{Script=Arabic})/gu;

export function showDirectionControls(text: string): string {
  return String(text).replace(DIRECTION_CONTROLS, (c) => `<U+${(c.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, '0')}>`);
}
