// The wall around a preview of what Novie wrote (Security, Dec 28, 2026). HTML and SVG of hers never stand in our own page: they are drawn in a frame with an origin
// of its own, which has no cookies, no storage and no way to this app, and whose policy lets it load and send nothing.
/** More than this is not drawn: a huge page can hold up the whole tab. */
export const MOST = 512 * 1024;
export type Drawable = 'page' | 'drawing';

/** Where the drawing itself begins, after an XML line, a doctype and any comments; -1 when it is no drawing. A walk, not one pattern: many comments would make that crawl. */
function drawingAt(code: string): number {
  for (let at = 0; ;) {
    while (/\s|\uFEFF/.test(code.charAt(at))) at += 1;
    if (/^<svg[\s/>]/i.test(code.slice(at, at + 5))) return at;
    const end = code.startsWith('<!--', at) ? '-->' : code.startsWith('<?', at) ? '?>' : /^<!doctype svg/i.test(code.slice(at, at + 13)) ? '>' : null, to = end === null ? -1 : code.indexOf(end, at);
    if (end === null || to < 0) return -1;
    at = to + end.length;
  }
}

/** What a block of code can be shown as, by its language or, without one, by how it begins. */
export function drawable(code: string, lang: string): Drawable | null {
  const l = lang.trim().toLowerCase().split(/[\s{]/)[0] ?? '', begins = code.trimStart().slice(0, 200).toLowerCase();
  if (!code.trim() || code.length > MOST) return null;
  if (l === 'svg' || ((l === '' || l === 'xml') && drawingAt(code) >= 0)) return 'drawing';
  if (l === 'html' || l === 'htm' || l === 'xhtml' || (l === '' && /^(<!doctype html|<html[\s>])/.test(begins))) return drawingAt(code) >= 0 ? 'drawing' : 'page';
  return null;
}

/** Nothing from anywhere, no scripts, no forms. Several policies only ever add up to a stricter one, so nothing in her page can loosen it. */
export const POLICY = "default-src 'none'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; base-uri 'none'; form-action 'none'";
/** The page is begun by us, with the policy first; hers comes after it, whole. */
export const walled = (code: string): string => `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="${POLICY}"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"></head><body>${code}`;

/** A drawing is only ever a picture: in an <img> nothing in it can run or load. */
export function asPicture(code: string): string {
  const at = drawingAt(code), tag = at < 0 ? '' : /^<svg(?:"[^"]*"|'[^']*'|[^>"'])*>/i.exec(code.slice(at))?.[0] ?? '';
  // without its namespace on the drawing itself (a part inside may have one of its own) a browser draws nothing
  const whole = tag && !/\sxmlns\s*=/.test(tag) ? `${code.slice(0, at + 4)} xmlns="http://www.w3.org/2000/svg"${code.slice(at + 4)}` : code;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(whole.trimStart())}`;
}
