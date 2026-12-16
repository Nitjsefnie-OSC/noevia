import type { Space } from '../../shared/spaces-api';
import type { Specialist } from '../../shared/specialists-api';
import { ASSISTANT_BRIEF_MAX, ASSISTANT_GLYPH_MAX, ASSISTANT_NAME_MAX, type FormProblem } from '../../shared/assistant-form';
import { t, tPlural } from '../i18n';
import '../i18n/spaces';

// Assistants in v2: fixed wording and small pure rules, no React and no network. As in lib/spaces-model.ts, a server refusal is read only for its stable code.

export const assistantSaveFailed = (): string => t('spaces.asst.saveFailed');
export const assistantDeleteFailed = (): string => t('spaces.asst.deleteFailed');
export const assistantLoadFailed = (): string => t('spaces.asst.loadFailedTitle');

export function formProblemText(p: FormProblem): string {
  switch (p) {
    case 'name-empty': return t('spaces.asst.nameEmpty');
    case 'name-long': return t('spaces.asst.nameLong', { max: ASSISTANT_NAME_MAX });
    case 'brief-long': return t('spaces.asst.briefLong', { max: ASSISTANT_BRIEF_MAX });
    case 'glyph-long': return t('spaces.asst.glyphLong', { max: ASSISTANT_GLYPH_MAX });
  }
}

export function saveFailureText(code: string | undefined): string {
  // The server answers `tools_unavailable` (503) while it is still reading the tool list; the same save works a moment later.
  if (code === 'tools_unavailable') return t('spaces.asst.toolsPreparing');
  return code === 'specialist_limit' ? t('spaces.asst.limit') : assistantSaveFailed();
}

/** The colours a person can pick. An assistant saved earlier with another tint still shows, in the nearest of these. */
export const TINT_CHOICES = [
  { id: 'primary', key: 'spaces.asst.tint.primary' },
  { id: 'secondary', key: 'spaces.asst.tint.secondary' },
  { id: 'success', key: 'spaces.asst.tint.success' },
  { id: 'warning', key: 'spaces.asst.tint.warning' },
] as const;

/** Colour classes for an assistant's mark (design tokens only). */
export function tintClasses(tint: string): string {
  switch (tint) {
    case 'primary': case 'info': return 'bg-selected text-brand';
    case 'success': return 'bg-selected text-success';
    case 'warning': case 'tertiary': return 'bg-selected text-warning';
    default: return 'bg-selected text-fg-muted';
  }
}

/** What an assistant may do, in one line: the Spaces it can write to and the default one. */
export function statusLine(c: Pick<Specialist, 'spaces' | 'defaultSpace'>, spaces: readonly Pick<Space, 'id' | 'name'>[] | null): string {
  if (c.spaces.length === 0) return t('spaces.asst.noWrite');
  const base = tPlural('spaces.asst.canWrite', c.spaces.length);
  const name = c.defaultSpace ? spaces?.find((s) => s.id === c.defaultSpace)?.name : undefined;
  return name ? t('spaces.asst.withDefault', { base, name }) : base;
}
