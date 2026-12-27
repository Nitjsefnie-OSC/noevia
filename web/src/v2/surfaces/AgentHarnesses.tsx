// Coding-agent harness chooser and the Always / Ask / Never permission policy (plan 2026-12-03-9slot-autorouter §3.1 and §3.3).
// Everything shown about a harness (its label, availability, sign-in state) comes from GET /api/code/harnesses; nothing here names a
// harness, vendor or model. Reason codes are worded in plain language and never printed raw. §3.2: no token file or path appears anywhere.
import { useEffect, useRef, useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';

import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible';
import { useFeature } from '../data/features';
import { t as tNow, useT } from '../i18n';
import '../i18n/agents';
import '../i18n/common';
import {
  POLICY_CATEGORIES,
  fetchHarnesses,
  fetchPolicy,
  isHarnessesMissing,
  HELD_CATEGORIES,
  policyModeAllowed,
  savePolicy,
  type Harness,
  type PolicyCategory,
  type PolicyMode,
  type PolicyProfile,
} from '../../shared/harnesses-api';

/** Plain words for a §3.1 `reason` code. An unknown code gets a generic sentence; a raw code is never shown. */
export function harnessReasonText(reason: string | null): string {
  switch (reason) {
    case 'cannot_pin': return tNow('agents.harness.reason.cannotPin');
    // The server only knows which one it runs for Code, not what else is on it: this one may well be there, and answer in chats.
    case 'not_installed': return tNow('agents.harness.reason.notInstalled');
    case 'disabled': return tNow('agents.harness.reason.disabled');
    default: return tNow('agents.harness.reason.unknown');
  }
}

type ListState =
  | { kind: 'loading' }
  | { kind: 'missing' }
  | { kind: 'error' }
  | { kind: 'ready'; harnesses: Harness[] };

/** Reads the harness registry the first time `wanted` is true (a list is about to be shown) and the `codeHarness` switch is known, so a
 *  page that only offers a picker asks nothing. Off, a 404 or a 405 all mean "not on this server": no fake list. */
export function useHarnesses(wanted = true): [ListState, () => void] {
  const flag = useFeature('codeHarness');
  const [state, setState] = useState<ListState>({ kind: 'loading' });
  const [attempt, setAttempt] = useState(0);
  const [asked, setAsked] = useState(wanted);
  if (wanted && !asked) setAsked(true);
  useEffect(() => {
    if (!asked || !flag.known) return;
    if (!flag.on) { setState({ kind: 'missing' }); return; }
    let live = true;
    setState({ kind: 'loading' });
    fetchHarnesses(attempt > 0)
      .then((harnesses) => { if (live) setState({ kind: 'ready', harnesses }); })
      .catch((err) => { if (live) setState(isHarnessesMissing(err) ? { kind: 'missing' } : { kind: 'error' }); });
    return () => { live = false; };
  }, [asked, flag.known, flag.on, attempt]);
  return [state, () => setAttempt((n) => n + 1)];
}

const MODES: PolicyMode[] = ['always', 'ask', 'never'];
const CATEGORY_KEY = {
  read_workspace: 'agents.policy.cat.readWorkspace',
  edit_workspace: 'agents.policy.cat.editWorkspace',
  shell: 'agents.policy.cat.shell',
  network: 'agents.policy.cat.network',
  read_outside_workspace: 'agents.policy.cat.readOutside',
  mcp_tools: 'agents.policy.cat.mcpTools',
  os_actions: 'agents.policy.cat.osActions',
} as const satisfies Record<PolicyCategory, string>;
const MODE_KEY = { always: 'agents.policy.always', ask: 'agents.policy.ask', never: 'agents.policy.never' } as const satisfies Record<PolicyMode, string>;

type PolicyState = { kind: 'loading' } | { kind: 'missing' } | { kind: 'error' } | { kind: 'ready'; policy: PolicyProfile };

/** §3.3: one Always / Ask / Never choice per category. "Always" is off for every write (policy-leaves never allows a write), and the row says so. */
export function HarnessPolicy({ defaultOpen = false }: { defaultOpen?: boolean }) {
  const t = useT();
  const [open, setOpen] = useState(defaultOpen);
  const [state, setState] = useState<PolicyState>({ kind: 'loading' });
  const [note, setNote] = useState<'saving' | 'saved' | 'failed' | null>(null);
  const seq = useRef(0);
  const noteRef = useRef<HTMLParagraphElement>(null);
  // A refused save puts the old choice back; its sentence sits below the last row, so bring it into view.
  useEffect(() => { if (note === 'failed') noteRef.current?.scrollIntoView?.({ block: 'nearest' }); }, [note]);
  useEffect(() => {
    if (!open || state.kind !== 'loading') return;
    let live = true;
    fetchPolicy()
      .then((policy) => { if (live) setState({ kind: 'ready', policy }); })
      .catch((err) => { if (live) setState(isHarnessesMissing(err) ? { kind: 'missing' } : { kind: 'error' }); });
    return () => { live = false; };
  }, [open, state.kind]);

  const choose = (category: PolicyCategory, mode: PolicyMode) => {
    if (state.kind !== 'ready' || !policyModeAllowed(category, mode) || state.policy[category] === mode) return;
    const before = state.policy;
    const next = { ...before, [category]: mode };
    const mine = ++seq.current;
    setState({ kind: 'ready', policy: next });
    setNote('saving');
    savePolicy(next)
      .then((saved) => { if (mine === seq.current) { setState({ kind: 'ready', policy: saved }); setNote('saved'); } })
      .catch(() => { if (mine === seq.current) { setState({ kind: 'ready', policy: before }); setNote('failed'); } });
  };

  return (
    <Collapsible open={open} onOpenChange={setOpen} className="flex flex-col gap-2" data-harness-policy={state.kind}>
      <CollapsibleTrigger className="flex min-h-touch items-center gap-1.5 self-start rounded-md text-sm font-medium text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand">
        <ChevronRight aria-hidden className={cn('size-4 transition-transform duration-fast', open && 'rotate-90')} />
        {t('agents.policy.title')}
      </CollapsibleTrigger>
      <CollapsibleContent className="flex flex-col gap-1 rounded-md bg-surface p-2">
        {state.kind === 'loading' && <p role="status" className="px-1.5 text-sm text-fg-muted">{t('agents.policy.loading')}</p>}
        {state.kind === 'missing' && <p data-policy-missing className="px-1.5 text-sm text-fg-muted">{t('agents.policy.missing')}</p>}
        {state.kind === 'error' && (
          <div role="alert" className="flex flex-wrap items-center gap-2 px-1.5 text-sm text-fg-muted">
            <span className="flex-1">{t('agents.policy.failed')}</span>
            <Button variant="secondary" size="sm" onClick={() => setState({ kind: 'loading' })}>{t('common.tryAgain')}</Button>
          </div>
        )}
        {state.kind === 'ready' && (
          <>
            <p className="px-1.5 text-xs text-fg-subtle">{t('agents.policy.hint')}</p>
            {POLICY_CATEGORIES.map((c) => {
              const label = t(CATEGORY_KEY[c]);
              const writes = !policyModeAllowed(c, 'always');
              // #291: the shell row names what it runs; the other locked rows keep the write wording.
              const why = c === 'shell' ? t('agents.policy.commandsAsk') : HELD_CATEGORIES.has(c) ? t('agents.policy.heldAsk') : t('agents.policy.writesAsk');
              return (
                <div key={c} data-policy-row={c} className="flex items-center gap-2 rounded-md px-1.5 py-1 max-md:flex-col max-md:items-stretch">
                  <span className="min-w-0 flex-1">
                    <span className="block text-sm">{label}</span>
                    {writes && <span data-policy-writes className="block text-xs text-fg-subtle">{why}</span>}
                  </span>
                  <div role="radiogroup" aria-label={t('agents.policy.groupLabel', { category: label })} className="flex shrink-0 gap-0.5 rounded-md bg-field p-0.5">
                    {MODES.map((mode) => {
                      const allowed = policyModeAllowed(c, mode);
                      const on = state.policy[c] === mode;
                      return (
                        <button key={mode} type="button" role="radio" aria-checked={on} data-policy-mode={mode} disabled={!allowed}
                          title={allowed ? undefined : why}
                          onClick={() => choose(c, mode)}
                          className={cn('min-w-16 flex-1 rounded-sm px-2 py-1 text-xs transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand',
                            on ? 'bg-elevated font-medium text-fg shadow-sm' : 'text-fg-muted hover:text-fg', allowed ? '' : 'cursor-not-allowed opacity-50 hover:text-fg-muted')}>
                          {t(MODE_KEY[mode])}
                        </button>
                      );
                    })}
                  </div>
                </div>
              );
            })}
            {note && (
              <p ref={noteRef} data-policy-note={note} role={note === 'failed' ? 'alert' : 'status'} className={cn('px-1.5 text-xs', note === 'failed' ? 'text-danger' : 'text-fg-subtle')}>
                {note === 'saving' ? t('agents.policy.saving') : note === 'saved' ? t('agents.policy.saved') : t('agents.policy.saveFailed')}
              </p>
            )}
          </>
        )}
      </CollapsibleContent>
    </Collapsible>
  );
}
