import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Check, ChevronLeft } from 'lucide-react';
import { PLANNER_PREPARATION, type CodeAction, type CodeState } from '../../shared/code/api';
import { Input } from '../components/ui/input';
import type { CodeForm } from '../data/code-form';
import { useServerSwitches } from '../data/server-switches';
import { useSession } from '../data/session';
import { actionName, harnessLabel, needsNetwork, prepWords } from '../lib/code-tab-model';
import { fixedFor, switchesFor } from '../lib/feature-places';
import { KNOWN_ACTIONS, actionLabel } from '../lib/task-model';
import { FeatureRows } from '../shell/FeatureRows';
import '../i18n/common';
import '../i18n/projects';
import '../i18n/settings';
import { useT, type Translate, type V2Key } from '../i18n';

const SHORT: readonly string[] = ['read_repository', 'edit_file', 'execute_command', 'install_dependency', 'network', 'delete', 'git_push'];
const nameOf = (a: CodeAction): string => (KNOWN_ACTIONS.has(a) ? actionLabel(a) : actionName(a));
/** "read, edit": what the task may do, in a few words. */
export function maySummary(t: Translate, capabilities: readonly CodeAction[], online: boolean): string {
  const on = capabilities.filter((a) => online || !needsNetwork(a)).map((a) => (SHORT.includes(a) ? t(`projects.code.may.${a}` as V2Key) : actionName(a)));
  return on.length > 0 ? on.join(', ') : t('projects.code.may.nothing');
}

type Which = 'repository' | 'harness' | 'preparation' | 'may' | 'sites' | 'server';

/** What can be chosen for a task: one line per choice, its name and what it is now. A press opens that choice alone. A choice with one answer has no line. */
export function CodeChoices({ state, form: f }: { state: CodeState; form: CodeForm }) {
  const t = useT();
  const [open, setOpen] = useState<Which | ''>('');
  const from = useServerSwitches(useSession().user.role === 'admin');
  // The server's own switches for code tasks, for an administrator, while there are any to show; an opened one stays until it is left.
  const server = open === 'server' || switchesFor('Code', from.list, new Set()).length > 0 || fixedFor('Code', from.list).length > 0;
  const box = useRef<HTMLDivElement>(null);
  const was = useRef<Which | ''>('');
  useEffect(() => {
    // Opened: the way back has the focus. Closed again: the line it was opened from.
    if (open) box.current?.querySelector<HTMLElement>('[data-choice-back]')?.focus(); else if (was.current) box.current?.querySelector<HTMLElement>(`[data-choice="${was.current}"]`)?.focus();
    was.current = open;
  }, [open]);
  const line = (which: Which, name: string, value: string) => <button key={which} type="button" data-choice={which} aria-expanded={false} onClick={() => setOpen(which)}><span>{name}</span><span>{value}</span></button>;
  const one = (name: string, options: { id: string; name: string }[], now: string, pick: (id: string) => void) => (
    <Opened name={name} onBack={() => setOpen('')}>
      {options.map((o) => <button key={o.id} type="button" aria-pressed={o.id === now} disabled={f.held} onClick={() => { pick(o.id); setOpen(''); }}><span>{o.name}</span>{o.id === now && <Check aria-hidden strokeWidth={1.75} />}</button>)}
    </Opened>
  );
  const prepared = (id: string) => prepWords(state.promptPreparation.find((m) => m.id === id)).label;
  const allowed = (a: CodeAction): string => {
    if (!f.online && needsNetwork(a)) return t(state.networkState === 'unavailable' ? 'projects.code.may.notNow' : 'projects.code.may.notHere');
    // The server lets a task reach the sites he names without asking, and no others (code-actions `decide`, the grant in code-harness `claim`). An installation
    // with a named site opens the same way, also with the network itself off.
    if (a === 'network' && f.sites.length > 0) return t('projects.code.may.named');
    if (!f.capabilities.includes(a)) return t('projects.code.may.never');
    if (a === 'network') return t('projects.code.may.unnamed');
    return t(a === 'read_repository' ? 'projects.code.may.yes' : 'projects.code.may.asks');
  };
  return (
    <div ref={box} id="code-choices" className="code-choices" onKeyDown={(e) => { if (e.key === 'Escape' && open) { e.stopPropagation(); setOpen(''); } }}>
      {open === '' && <>
        {state.repositories.length > 1 && line('repository', t('projects.code.repository'), f.repository)}
        {state.harnesses.length > 1 && line('harness', t('projects.code.assistant'), harnessLabel(state.harnesses.find((h) => h.id === f.harness) ?? state.harnesses[0]))}
        {f.offered.length > 1 && line('preparation', t('projects.code.prepares'), prepared(f.preparation))}
        {f.preparation === PLANNER_PREPARATION && <button type="button" data-choice="plan" role="switch" aria-checked={f.readPlan} disabled={f.held} onClick={() => f.choose({ readPlan: !f.readPlan })}><span>{t('projects.code.readPlan')}</span><span>{t(f.readPlan ? 'projects.code.may.yes' : 'projects.code.may.no')}</span></button>}
        {line('may', t('projects.code.mayDo'), maySummary(t, f.capabilities, f.online))}
        {f.asksSites && line('sites', t('projects.code.sites'), f.sites.join(', ') || t('projects.code.may.noSites'))}
        {server && line('server', t('settings.everyone'), '')}
      </>}
      {open === 'repository' && one(t('projects.code.repository'), state.repositories.map((r) => ({ id: r.id, name: r.id })), f.repository, (repository) => f.choose({ repository }))}
      {open === 'harness' && one(t('projects.code.assistant'), state.harnesses.map((h) => ({ id: h.id, name: harnessLabel(h) })), f.harness, (harness) => f.choose({ harness }))}
      {open === 'preparation' && one(t('projects.code.prepares'), f.offered.map((m) => ({ id: m.id, name: prepWords(m).label })), f.preparation, (preparation) => f.choose({ preparation }))}
      {open === 'may' && (
        <Opened name={t('projects.code.mayDo')} onBack={() => setOpen('')}>
          {state.capabilities.map((a) => {
            const off = !f.online && needsNetwork(a);
            return <button key={a} type="button" role="switch" data-may={a} aria-checked={!off && f.capabilities.includes(a)} disabled={off || f.held} onClick={() => f.toggle(a)}><span>{nameOf(a)}</span><span>{allowed(a)}</span></button>;
          })}
        </Opened>
      )}
      {open === 'sites' && (
        <Opened name={t('projects.code.sites')} onBack={() => setOpen('')}>
          <Input value={f.domains} disabled={f.held} onChange={(e) => f.choose({ domains: e.target.value })} placeholder="registry.npmjs.org, pypi.org" aria-label={t('projects.code.sites')} />
        </Opened>
      )}
      {open === 'server' && <Opened name={t('settings.everyone')} onBack={() => setOpen('')}><FeatureRows place="Code" from={from} /></Opened>}
    </div>
  );
}

function Opened({ name, onBack, children }: { name: string; onBack: () => void; children: ReactNode }) {
  const t = useT();
  return (
    <div role="group" aria-label={name} className="code-choice-open">
      <button type="button" data-choice-back="" aria-label={`${t('common.back')}: ${name}`} onClick={onBack}><ChevronLeft aria-hidden strokeWidth={1.75} /><span>{name}</span></button>
      {children}
    </div>
  );
}
