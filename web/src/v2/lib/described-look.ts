// "Describe a change" (Settings > Mods): asks the server for a look in the person's own words (POST /api/mods/describe) and makes it readable before
// anyone sees it. The answer goes through the same strict check as a pasted mod, whatever the server or a model said.
import { apiFetch } from '../../shared/api';
import { parseThemeModJson, type InstalledMod, type ThemeModTokens } from '../shell/mods-model';
import { contrast, contrastIssues, luminance, mix, toHex, type CustomColors } from '../shell/theme';

export type DescribeProblem = 'busy' | 'noModel' | 'nothing' | 'notAvailable' | 'failed';
export type Described = { ok: true; mod: InstalledMod } | { ok: false; problem: DescribeProblem };
export const MAX_DESCRIPTION = 300;

const PROBLEM: Readonly<Record<string, DescribeProblem>> = { busy: 'busy', no_model: 'noModel', nothing: 'nothing', not_available: 'notAvailable' };

/** `fallbackName` names a look the model gave no usable name. Throws only when `signal` was aborted. */
export async function describeLook(text: string, current: CustomColors, fallbackName: string, signal: AbortSignal): Promise<Described> {
  const failed: Described = { ok: false, problem: 'failed' };
  try {
    const mode = luminance(current.bg) > 0.4 ? 'light' : 'dark';
    const res = await apiFetch('/api/mods/describe', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ text, mode, current }), signal });
    const body = (await res.json().catch(() => null)) as { code?: unknown; mod?: { name?: unknown } } | null;
    if (!res.ok) {
      const code = typeof body?.code === 'string' ? body.code : '';
      return { ok: false, problem: Object.hasOwn(PROBLEM, code) ? PROBLEM[code] : res.status === 404 ? 'notAvailable' : 'failed' };
    }
    const mod = body?.mod;
    if (!mod || typeof mod !== 'object') return failed;
    // "keep" is the model's word for "as it was", never a name.
    const name = typeof mod.name === 'string' && !/^(keep)?$/i.test(mod.name.trim()) ? mod.name : fallbackName;
    const read = parseThemeModJson(JSON.stringify({ ...mod, name }));
    return read.ok ? { ok: true, mod: read.mod } : failed;
  } catch (e) {
    if (signal.aborted) throw e;
    return failed;
  }
}

const groundIssues = (c: CustomColors) => contrastIssues(c).filter((i) => i.label !== 'Accent on background');

/** The look with its text and accent moved just far enough that everything stays readable; `adjusted` says whether anything moved. */
export function readableLook(theme: ThemeModTokens, current: CustomColors): { theme: ThemeModTokens; adjusted: boolean } {
  const c: CustomColors = { bg: theme.bg ?? current.bg, surface: theme.surface ?? current.surface, text: theme.text ?? current.text, accent: theme.accent ?? current.accent };
  const before = { ...c };
  if (theme.bg || theme.surface || theme.text) {
    const asked = { ...c };
    const [black, white] = [toHex([0, 0, 0])!, toHex([255, 255, 255])!];
    const far = contrast(white, c.bg) >= contrast(black, c.bg) ? white : black;
    const near = far === white ? black : white;
    // First the text, then the cards, and only for a page in the middle greys the page itself.
    for (let step = 0; step <= 20 && groundIssues(c).length > 0; step++) {
      c.bg = mix(near, asked.bg, Math.max(0, step - 5) / 15);
      c.text = mix(far, asked.text, Math.min(1, step / 4));
      if (step >= 4) c.surface = mix(c.text, c.bg, 0.05);
    }
  }
  const askedAccent = c.accent;
  if (theme.accent || c.bg !== current.bg) for (let step = 1; step <= 10 && contrast(c.accent, c.bg) < 3; step++) c.accent = mix(c.text, askedAccent, step / 10);
  const out: ThemeModTokens = { ...theme };
  for (const k of ['bg', 'surface', 'text', 'accent'] as const) if (theme[k] || c[k] !== before[k]) out[k] = c[k];
  return { theme: out, adjusted: (['bg', 'surface', 'text', 'accent'] as const).some((k) => c[k] !== before[k]) };
}

/** `name`, or "name 2", "name 3"… when a mod already has it: a new look never replaces one that was kept. */
export function freeName(name: string, taken: readonly string[]): string {
  const has = new Set(taken.map((n) => n.toLowerCase()));
  if (!has.has(name.toLowerCase())) return name;
  const base = name.slice(0, 44).trimEnd();
  for (let n = 2; ; n++) if (!has.has(`${base} ${n}`.toLowerCase())) return `${base} ${n}`;
}
