// Who answered a reply when routing overflowed (plan 2026-12-03-9slot-autorouter §2.3 steps 4–5). Both values arrive on the chat stream
// and (#291) on saved history entries; they are untrusted: they are read here and nowhere else. The label is the server's driver label, shown as given; nothing branches on it.

import { parseEarlier, type Earlier } from './cli-earlier';

/** §1.4 / §2.3 step 4: `kind: 'cloud'` means a cloud provider answered this reply; `'account'` one of the person's own sign-ins (`provider` is its
 *  row, `label` its short name, `model` what its program said it ran; missing when it did not say; `earlier` what of the chat went along, missing
 *  on a server that sends only the new message). */
export interface AnsweredBy { kind: 'local' | 'cloud' | 'account'; label: string; provider?: string; model?: string; earlier?: Earlier }
/** §2.3 step 5: the turn's usual slot was busy (`busyWith`: the slot or job holding its lane), so `label` answered instead. */
export interface OverflowNotice { label: string; busyWith: string | null }

const MAX_LABEL = 80;
const cleanLabel = (v: unknown): string | null => (typeof v === 'string' && v.trim() ? v.trim().slice(0, MAX_LABEL) : null);

/** Reads `answeredBy` from a stream event; anything malformed is ignored (nothing renders). */
export function parseAnsweredBy(raw: unknown): AnsweredBy | null {
  if (!raw || typeof raw !== 'object') return null;
  const { kind, label, provider, model, earlier } = raw as { kind?: unknown; label?: unknown; provider?: unknown; model?: unknown; earlier?: unknown };
  const text = cleanLabel(label);
  if (kind === 'account') {
    if (!text || typeof provider !== 'string' || !/^[a-z0-9._-]{1,60}-cli$/.test(provider)) return null;
    const ran = cleanLabel(model);
    const along = parseEarlier(earlier);
    return { kind, label: text, provider, ...(ran ? { model: ran } : {}), ...(along ? { earlier: along } : {}) };
  }
  if ((kind !== 'local' && kind !== 'cloud') || !text) return null;
  return { kind, label: text };
}

/** Reads an `overflow` stream event or a saved entry's `overflow` (both `{ label, busyWith }`); without a label there is
 *  nothing to say, so nothing renders. */
export function parseOverflow(raw: unknown): OverflowNotice | null {
  if (!raw || typeof raw !== 'object') return null;
  const ev = raw as { label?: unknown; busyWith?: unknown };
  const label = cleanLabel(ev.label);
  if (!label) return null;
  return { label, busyWith: typeof ev.busyWith === 'string' && /^[a-z0-9_:-]{1,64}$/.test(ev.busyWith) ? ev.busyWith : null };
}
