import { apiFetch } from '../../shared/api';

// The "Novie can use the Diary" switch (/api/diary/hermes-bridge/novie-switch). Owner browser session only. No reply ever holds a
// secret, a token or Diary text. GET is the truth: every change is followed by what the server answered.

export type NovieDiaryState = 'off' | 'waiting_for_mac' | 'on';
export interface NovieToken { id: string; label: string }
export interface NovieDiary {
  available: boolean;
  unavailableReason: 'persistent_grant_disabled' | 'no_service_token' | null;
  enabled: boolean;
  state: NovieDiaryState;
  candidateTokens: NovieToken[];
}
export class NovieDiaryError extends Error {
  constructor(readonly code: string, readonly status: number) { super(code); }
}

const PATH = '/api/diary/hermes-bridge/novie-switch';

/** Anything unexpected reads as the careful answer: a damaged reply never shows the access as off when the server said on, nor as working. */
export function parseNovieDiary(value: unknown): NovieDiary {
  const v = (value && typeof value === 'object' ? value : {}) as Record<string, unknown>;
  if (typeof v.enabled !== 'boolean') throw new NovieDiaryError('bad_reply', 200);
  const reason = v.unavailableReason;
  return {
    available: v.available === true,
    unavailableReason: reason === 'persistent_grant_disabled' || reason === 'no_service_token' ? reason : null,
    enabled: v.enabled,
    state: !v.enabled ? 'off' : v.state === 'on' ? 'on' : 'waiting_for_mac',
    candidateTokens: Array.isArray(v.candidateTokens)
      ? v.candidateTokens.filter((x): x is NovieToken => !!x && typeof x.id === 'string' && typeof x.label === 'string').map((x) => ({ id: x.id, label: x.label }))
      : [],
  };
}

async function read(r: Response): Promise<NovieDiary> {
  const body: unknown = await r.json().catch(() => null);
  if (!r.ok) {
    const code = (body as { error?: unknown } | null)?.error;
    throw new NovieDiaryError(typeof code === 'string' ? code : 'unknown', r.status);
  }
  return parseNovieDiary(body);
}

export const fetchNovieDiary = async (): Promise<NovieDiary> => read(await apiFetch(PATH));
const post = async (action: string, body: unknown): Promise<NovieDiary> =>
  read(await apiFetch(`${PATH}/${action}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }));
export const enableNovieDiary = (serviceTokenId?: string): Promise<NovieDiary> => post('enable', { confirmed: true, ...(serviceTokenId ? { serviceTokenId } : {}) });
export const disableNovieDiary = (): Promise<NovieDiary> => post('disable', {});
