// Coding-agent harness chooser and the Always / Ask / Never permission policy (plan 2026-12-03-9slot-autorouter §3.1 and §3.3).
// Everything shown about a harness (its label, availability, sign-in state) comes from GET /api/code/harnesses; nothing here names a
// harness, vendor or model. Reason codes are worded in plain language and never printed raw. §3.2: no token file or path appears anywhere.
import { useEffect, useRef, useState } from 'react';
import { ChevronRight, Terminal } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { RadioGroup, RadioGroupItem } from '../components/ui/radio-group';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible';
import { useFeature } from '../data/features';
import { t as tNow, useT } from '../i18n';
import '../i18n/agents';
import '../i18n/common';
import {
  POLICY_CATEGORIES, fetchHarnesses, fetchPolicy, isHarnessesMissing, policyModeAllowed, savePolicy,
  type Harness, type PolicyCategory, type PolicyMode, type PolicyProfile,
} from '../../shared/harnesses-api';

/** Plain words for a §3.1 `reason` code. An unknown code gets a generic sentence; a raw code is never shown. */
export function harnessReasonText(reason: string | null): string {
  switch (reason) {
    case 'cannot_pin': return tNow('agents.harness.reason.cannotPin');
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

/** Reads the harness registry once the `codeHarness` switch is known. Off, a 404 or a 405 all mean "not on this server": no fake list. */
export function useHarnesses(): [ListState, () => void] {
  const flag = useFeature('codeHarness');
  const [state, setState] = useState<ListState>({ kind: 'loading' });
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!flag.known) return;
    if (!flag.on) { setState({ kind: 'missing' }); return; }
    let live = true;
    setState({ kind: 'loading' });
    fetchHarnesses()
      .then((harnesses) => { if (live) setState({ kind: 'ready', harnesses }); })
      .catch((err) => { if (live) setState(isHarnessesMissing(err) ? { kind: 'missing' } : { kind: 'error' }); });
    return () => { live = false; };
  }, [flag.known, flag.on, attempt]);
  return [state, () => setAttempt((n) => n + 1)];
}

function HarnessRow({ h, selected }: { h: Harness; selected: boolean }) {
  const t = useT();
  const loginOnly = !h.signedIn && h.authModes.includes('cli_login');
  return (
    <div data-harness={h.id} data-available={h.available ? 'true' : 'false'}
      className={cn('flex flex-col gap-1 rounded-md px-1.5 py-1.5 transition-colors duration-instant', selected && 'bg-selected', h.available ? '' : 'opacity-80')}>
      <label className={cn('flex items-center gap-2 phone:min-h-touch', h.available ? 'cursor-pointer' : 'cursor-not-allowed')}>
        <RadioGroupItem value={h.id} aria-label={h.label} disabled={!h.available} />
        <span className="min-w-0 flex-1 truncate text-sm">{h.label}</span>
        {h.available && (
          <span data-harness-signin={h.signedIn ? 'in' : 'out'} className="shrink-0 text-xs text-fg-subtle">
            {h.signedIn ? t('agents.harness.signedIn') : h.localEndpoint ? t('agents.harness.localEndpoint') : t('agents.harness.signedOut')}
          </span>
        )}
      </label>
      {!h.available && <p data-harness-reason className="pl-6 text-xs text-fg-muted">{harnessReasonText(h.reason)}</p>}
      {h.available && loginOnly && (
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 pl-6">
          {/* No terminal pane exists in the web app yet, so the CLI's own login cannot run from here: the action is shown, off, with why. */}
          <Button data-harness-signin-action variant="secondary" size="sm" disabled aria-describedby={`signin-why-${h.id}`}>
            <Terminal /> {t('agents.harness.signInTerminal')}
          </Button>
          <span id={`signin-why-${h.id}`} className="text-xs text-fg-subtle">{t('agents.harness.signInLater')}</span>
        </div>
      )}
    </div>
  );
}

/** §4.2: inline first-message chooser, inside the composer area (not a modal). Lists the server's harnesses; Start needs an available one. */
export function HarnessChooser({
  task, value, onChange, onStart, onCancel,
}: { task: string; value: string; onChange: (id: string, label: string) => void; onStart: () => void; onCancel: () => void }) {
  const t = useT();
  const [state, retry] = useHarnesses();
  // The chooser grows the composer upward; on small screens that pushes it above the fold, so bring it into view when it first appears.
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => { ref.current?.scrollIntoView({ block: 'nearest' }); }, []);
  const list = state.kind === 'ready' ? state.harnesses : [];
  const usable = list.filter((h) => h.available);
  const chosen = usable.find((h) => h.id === value);
  // Nothing chosen yet (or the choice is gone): preselect the first harness that can run.
  const first = usable[0];
  useEffect(() => {
    if (!chosen && first) onChange(first.id, first.label);
  }, [chosen, first, onChange]);
  return (
    <div ref={ref} data-harness-chooser={state.kind} className="flex scroll-my-4 flex-col gap-3 rounded-md bg-field p-3" role="group" aria-label={t('agents.harness.runWith')}>
      <div className="min-w-0">
        <span className="block text-sm font-medium">{t('agents.harness.runWith')}</span>
        <span className="block truncate text-xs text-fg-subtle">“{task}”</span>
      </div>
      {state.kind === 'loading' && <p role="status" className="text-sm text-fg-muted">{t('agents.harness.loading')}</p>}
      {state.kind === 'missing' && <p data-harness-missing className="text-sm text-fg-muted">{t('agents.harness.missing')}</p>}
      {state.kind === 'error' && (
        <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-fg-muted">
          <span className="flex-1">{t('agents.harness.failed')}</span>
          <Button variant="secondary" size="sm" onClick={retry}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {state.kind === 'ready' && list.length === 0 && <p data-harness-empty className="text-sm text-fg-muted">{t('agents.harness.empty')}</p>}
      {list.length > 0 && (
        <RadioGroup value={chosen?.id ?? ''} onValueChange={(id) => { const h = usable.find((x) => x.id === id); if (h) onChange(h.id, h.label); }}
          className="flex flex-col gap-1 rounded-md bg-surface p-2">
          {list.map((h) => <HarnessRow key={h.id} h={h} selected={chosen?.id === h.id} />)}
        </RadioGroup>
      )}
      {state.kind === 'ready' && list.length > 0 && <HarnessPolicy />}
      <div className="flex justify-end gap-2">
        <Button variant="ghost" size="sm" onClick={onCancel}>{t('common.cancel')}</Button>
        <Button size="sm" onClick={onStart} disabled={!chosen}>{t('agents.harness.start')}</Button>
      </div>
    </div>
  );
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
      <CollapsibleTrigger className="flex items-center gap-1.5 self-start rounded-md text-sm text-fg-muted hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand">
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
              const why = c === 'shell' ? t('agents.policy.commandsAsk') : t('agents.policy.writesAsk');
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
              <p data-policy-note={note} role={note === 'failed' ? 'alert' : 'status'} className={cn('px-1.5 text-xs', note === 'failed' ? 'text-danger' : 'text-fg-subtle')}>
                {note === 'saving' ? t('agents.policy.saving') : note === 'saved' ? t('agents.policy.saved') : t('agents.policy.saveFailed')}
              </p>
            )}
          </>
        )}
      </CollapsibleContent>
    </Collapsible>
  );
}
