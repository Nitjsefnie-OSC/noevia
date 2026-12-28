// The wall around a preview of what Novie wrote (Security, Dec 28, 2026). HTML and SVG of hers never stand in our own page: they are drawn in a frame with an origin
// of its own, which has no cookies, no storage and no way to this app, and whose policy lets it load and send nothing.
/** More than this is not drawn: a huge page can hold up the whole tab. */
export const MOST = 512 * 1024;
export type Drawable = 'page' | 'drawing';

/** What a block of code can be shown as, by its language or, without one, by how it begins. */
export function drawable(code: string, lang: string): Drawable | null {
  const l = lang.trim().toLowerCase().split(/[\s{]/)[0] ?? '', begins = code.trimStart().slice(0, 200).toLowerCase();
  if (!code.trim() || code.length > MOST) return null;
  if (l === 'svg' || ((l === '' || l === 'xml') && /^(<\?xml[^>]*>\s*)?(<!--[^]*?-->\s*)?<svg[\s>]/.test(begins))) return 'drawing';
  if (l === 'html' || l === 'htm' || l === 'xhtml' || (l === '' && /^(<!doctype html|<html[\s>])/.test(begins))) return /^(<\?xml[^>]*>\s*)?<svg[\s>]/.test(begins) ? 'drawing' : 'page';
  return null;
}

/** Nothing from anywhere, no scripts, no forms. Several policies only ever add up to a stricter one, so nothing in her page can loosen it. */
export const POLICY = "default-src 'none'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; base-uri 'none'; form-action 'none'";
/** The page is begun by us, with the policy first; hers comes after it, whole. */
export const walled = (code: string): string => `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="${POLICY}"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"></head><body>${code}`;

/** A drawing is only ever a picture: in an <img> nothing in it can run or load. */
export const asPicture = (code: string): string => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(/\sxmlns\s*=/.test(code.slice(0, 2000)) ? code : code.replace(/<svg/i, '<svg xmlns="http://www.w3.org/2000/svg"'))}`;
