import type { KeyboardEvent } from 'react';
import { Check, MessageSquare, Terminal } from 'lucide-react';
import { decideDispatch, type ChatMode } from '../../shared/chat-mode';
import '../i18n/chat';
import { useT, type Translate, type V2Key } from '../i18n';
import type { TaskAccess } from '../data/task-access';
import { cn } from '../lib/utils';
import { go } from '../shell/routes';
import { Button } from './ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from './ui/dropdown-menu';

const ORDER: ChatMode[] = ['chat', 'codeTask'];
/** "Chat" or "Task" in the interface language ('codeTask' is the internal id). */
export const modeName = (t: Translate, mode: ChatMode): string => t(`chat.modeName.${mode}` as V2Key);
const modeHint = (t: Translate, mode: ChatMode): string => t(`chat.modeHint.${mode}` as V2Key);

/** C27 / #247: Chat or Task for the next message. Shown only to an administrator while the server's code harness is on (classic's rule: everyone
 *  else sees a plain composer with no Task option and no hint). Task runs inside a project, so in a free chat it is disabled and says why.
 *  Above the measured composer @container breakpoint (@lg = 32rem / 512px, above the 458-468px wrap threshold) the segmented control stays inline;
 *  below it, it collapses into a 2-item icon menu (same pattern as the Plus menu) so the toolbar stays on a single row. */
export function ModeToggle({ mode, access, projectId, disabled, onChoose }: { mode: ChatMode; access: TaskAccess; projectId: string | null; disabled: boolean; onChoose: (mode: ChatMode) => void }) {
  const t = useT();
  if (!access.offered || !access.known) return null;
  const needsProject = !projectId;
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const next = ORDER[(ORDER.indexOf(mode) + step + ORDER.length) % ORDER.length];
    if (next === 'codeTask' && needsProject) return;
    onChoose(next);
    requestAnimationFrame(() => (e.currentTarget.querySelector<HTMLElement>(`[data-mode="${next}"]`))?.focus());
  };
  const ActiveIcon = mode === 'codeTask' ? Terminal : MessageSquare;
  return (
    <>
      <div className="inline-flex shrink-0 @lg:hidden">
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              variant="ghost"
              size="icon-sm"
              data-mode-trigger={mode}
              disabled={disabled}
              aria-label={t('chat.modeSwitch.menuAria', { mode: modeName(t, mode) })}
              title={modeHint(t, mode)}
            >
              <ActiveIcon strokeWidth={1.75} />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start">
            {ORDER.map((m) => {
              const off = disabled || (m === 'codeTask' && needsProject);
              const Icon = m === 'codeTask' ? Terminal : MessageSquare;
              return (
                <DropdownMenuItem
                  key={m}
                  disabled={off}
                  title={m === 'codeTask' && needsProject ? t('chat.modeSwitch.needsProject') : modeHint(t, m)}
                  onSelect={() => { if (!off) onChoose(m); }}
                >
                  <Icon className="size-4" strokeWidth={1.75} />
                  <span className="flex-1">{modeName(t, m)}</span>
                  {m === mode && <Check className="size-4 text-brand" aria-hidden />}
                </DropdownMenuItem>
              );
            })}
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
      <div role="radiogroup" aria-label={t('chat.modeSwitch.label')} onKeyDown={onKey} className="hidden h-8 phone:min-h-touch shrink-0 items-center rounded-md bg-surface p-0.5 text-sm @lg:inline-flex">
        {ORDER.map((m) => {
          const off = disabled || (m === 'codeTask' && needsProject);
          return (
            <button
              key={m}
              type="button"
              role="radio"
              data-mode={m}
              aria-checked={m === mode}
              tabIndex={m === mode ? 0 : -1}
              disabled={off}
              title={m === 'codeTask' && needsProject ? t('chat.modeSwitch.needsProject') : modeHint(t, m)}
              onClick={() => onChoose(m)}
              className={cn('h-7 phone:min-h-touch rounded-sm px-2.5 transition-colors duration-instant disabled:opacity-50', m === mode ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:text-fg')}
            >
              {modeName(t, m)}
            </button>
          );
        })}
      </div>
    </>
  );
}

/** What the chosen mode will do, with the repository choice. A Task that cannot run says so instead of failing the send.
 *  In a free chat, Task cannot be chosen; why, and the way to a project, show only on the empty chat (`freeChatHint`), where the choice is made.
 *  Once the chat has messages the disabled Task button's own title carries the reason, so the line does not sit on every reply (web#300). */
export function ModeCaption({ mode, access, projectId, repository, disabled, onRepository, freeChatHint = false }: { mode: ChatMode; access: TaskAccess; projectId: string | null; repository: string | null; disabled: boolean; onRepository: (id: string) => void; freeChatHint?: boolean }) {
  const t = useT();
  if (!access.offered || !access.known) return null;
  const decision = decideDispatch({ mode, harnessEnabled: access.harnessEnabled, canUseCode: access.canUseCode, projectId, repository });
  if (!projectId) {
    if (!freeChatHint) return null;
    return (
      <p className="flex flex-wrap items-center gap-x-2 text-xs text-fg-subtle">
        <span>{t('chat.modeSwitch.needsProject')}</span>
        <button type="button" className="underline underline-offset-2 hover:text-fg" onClick={() => go('projects')}>{t('chat.modeSwitch.openProjects')}</button>
      </p>
    );
  }
  if (mode !== 'codeTask') return null;
  if (decision.harness === 'codeTask') {
    return (
      <p className="flex min-w-0 flex-wrap items-center gap-x-1.5 text-xs text-fg-muted" aria-live="polite">
        <span>{t('chat.modeSwitch.runsIn')}</span>
        {access.repositories.length > 1
          ? <select aria-label={t('chat.modeSwitch.repository')} value={repository ?? ''} disabled={disabled} onChange={(e) => onRepository(e.currentTarget.value)} className="h-7 min-w-0 max-w-full rounded-md bg-field px-1.5 text-xs text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand">{access.repositories.map((r) => <option key={r} value={r}>{r}</option>)}</select>
          : <strong className="min-w-0 break-all font-medium text-fg">{repository}</strong>}
      </p>
    );
  }
  return <p role="status" className="text-xs text-warning">{decision.reason ? t('chat.modeSwitch.sentAsChat', { reason: t(`chat.modeSwitch.reason.${decision.reason}` as V2Key) }) : ''}</p>;
}
