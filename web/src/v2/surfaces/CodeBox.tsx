import { useEffect, useState } from 'react';
import { ArrowUp, ChevronDown, Folder, SlidersHorizontal, Square } from 'lucide-react';
import { PLANNER_PREPARATION, type CodeAction, type CodeState, type CodeTask } from '../../shared/code/api';
import { effectivePreparationId, offeredPreparations } from '../../shared/code-panel-copy';
import { composerKeyAction, useAccountPreferences } from '../../shared/user-preferences';
import type { Project } from '../../shared/types';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import type { CodeProject } from '../data/code-project';
import { fetchNovieDiary } from '../data/novie-diary';
import { KNOWN_ACTIONS, actionLabel } from '../lib/task-model';
import { actionName, codePaused, domainList, harnessLabel, isActiveCode, needsDomains, needsNetwork, prepWords } from '../lib/code-tab-model';
import { goPath } from '../shell/routes';
import { openSettingsPage } from '../shell/settings-nav';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

const SELECT = 'h-control w-full min-w-0 rounded-md bg-field px-2 text-sm text-fg focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50';

/** Why no task starts, in plain words, and the way to the switch. */
export function PausedNotice() {
  const t = useT();
  return (
    <div role="status" data-code-paused="" className="code-paused"><p>{codePaused()}</p>
      <Button size="sm" variant="secondary" className="phone:min-h-touch" onClick={() => openSettingsPage('Account')}>{t('projects.code.pausedOpen')}</Button></div>
  );
}

/** The box at the bottom: what to do, in which project, by which assistant; the rest under Options. While a task of this project works the box holds Stop. A task
 *  that ended cannot be continued by the server, so from there the box starts a new one in the same project, and says so. */
export function CodeBox({ project, projects, code, state, task, onProject, onStop }: {
  project: Project; projects: Project[]; code: CodeProject; state: CodeState; task?: CodeTask; onProject: (id: string) => void; onStop: (task: CodeTask) => void;
}) {
  const t = useT();
  const { sendKey } = useAccountPreferences();
  const [prompt, setPrompt] = useState('');
  const [options, setOptions] = useState(false);
  const [repository, setRepository] = useState(state.repositories[0]?.id ?? '');
  const [capabilities, setCapabilities] = useState<CodeAction[]>(state.defaultCapabilities ?? []);
  const [domains, setDomains] = useState('');
  const [harness, setHarness] = useState(state.harnesses[0]?.id ?? '');
  const [preparation, setPreparation] = useState('direct');
  const [reviewPlan, setReviewPlan] = useState(true);
  const [pausedNow, setPausedNow] = useState(false);
  // Asked once per page: with the Diary open to Novie the server starts no task, and the reason belongs here before anything is typed.
  useEffect(() => {
    let live = true;
    fetchNovieDiary().then((d) => { if (live) setPausedNow(d.jobsPaused); }, () => undefined);
    return () => { live = false; };
  }, []);
  const paused = pausedNow || code.paused;

  const { busy, running } = code;
  const online = state.network === true;
  const offered = offeredPreparations(state.promptPreparation);
  const prep = effectivePreparationId(offered, preparation);
  const noRepositories = state.repositories.length === 0;
  const noHarnesses = state.harnesses.length === 0;
  const activeHarness = state.harnesses.some((h) => h.id === harness) ? harness : (state.harnesses[0]?.id ?? '');
  const held = running || !!busy;
  const live = state.tasks.find((x): x is CodeTask => x.status !== 'unreadable' && isActiveCode(x));
  // On the page of a task that is over, another one of the project may be at work: its own page has the Stop.
  const stoppable = task ? (isActiveCode(task) ? task : undefined) : live;
  const may = capabilities.filter((a) => online || !needsNetwork(a));
  const toggle = (a: CodeAction) => setCapabilities((list) => (list.includes(a) ? list.filter((x) => x !== a) : [...list, a]));
  const ready = !!prompt.trim() && !!repository && !noHarnesses && !held;
  const start = async () => {
    if (!ready) return;
    const id = await code.start({
      repository, prompt, capabilities: may, harness: activeHarness, promptPreparation: prep,
      ...(prep === PLANNER_PREPARATION && reviewPlan ? { approvePlan: true } : {}), domains: domainList(domains),
    });
    if (id) { setPrompt(''); goPath('code', project.id, id); }
  };
  const placeholder = task && !isActiveCode(task) ? t('projects.code.nextIn', { project: project.name }) : t('projects.code.whatPlaceholder');
  const waits = live?.status === 'waiting_approval';

  return (
    <div className="code-box-wrap">
      {paused && <PausedNotice />}
      {noRepositories && <p role="status" className="code-box-note">{t('projects.code.noRepos')} <span className="text-fg-subtle">{t('projects.code.technical')} <code>CODE_REPOS</code></span></p>}
      {noHarnesses && (
        <p id="code-no-harness-note" role="status" data-code-no-harness="" className="code-box-note">{t('projects.code.assistantColon')} {t('projects.code.noHarness')}.{' '}
          <a href="#/settings/agent-providers" onClick={(e) => { e.preventDefault(); openSettingsPage('agent-providers'); }}>{t('projects.code.noHarnessSetup')}</a></p>
      )}
      {options && (
        <div id="code-options" className="code-options">
          <div className="grid min-w-0 gap-3 sm:grid-cols-2">
            <label className="flex min-w-0 flex-col gap-1 text-sm">{t('projects.code.repository')}
              <select value={repository} disabled={noRepositories || held} onChange={(e) => setRepository(e.target.value)} aria-label={t('projects.code.repository')} className={SELECT}>
                {state.repositories.map((r) => <option key={r.id} value={r.id}>{r.id}</option>)}
              </select>
            </label>
            {offered.length > 0 && (
              <div className="flex min-w-0 flex-col gap-1 text-sm">
                <label className="flex min-w-0 flex-col gap-1">{t('projects.code.prepares')}
                  <select value={prep} disabled={held} onChange={(e) => setPreparation(e.target.value)} aria-label={t('projects.code.prepares')} className={SELECT}>{offered.map((m) => <option key={m.id} value={m.id}>{prepWords(m).label}</option>)}</select>
                </label>
                <p className="text-xs text-fg-subtle">{prepWords(state.promptPreparation.find((m) => m.id === prep)).reason}</p>
                {prep === PLANNER_PREPARATION && (
                  <label className="flex items-center gap-2 text-sm phone:min-h-touch"><input type="checkbox" checked={reviewPlan} disabled={held} onChange={(e) => setReviewPlan(e.target.checked)} className="size-4 accent-brand" /> {t('projects.code.readPlan')}</label>
                )}
              </div>
            )}
          </div>
          <fieldset className="flex flex-col gap-1.5">
            <legend className="pb-1 text-sm font-medium">{t('projects.code.mayDo')}</legend>
            <p className="text-xs text-fg-muted">{t('projects.code.mayDoHint')}</p>
            <div className="grid gap-1 sm:grid-cols-2">
              {state.capabilities.map((a) => {
                const unavailable = !online && needsNetwork(a);
                return (
                  <label key={a} className={`flex min-w-0 items-center gap-2 text-sm phone:min-h-touch ${unavailable ? 'text-fg-subtle' : ''}`}>
                    <input type="checkbox" className="size-4 accent-brand" checked={!unavailable && capabilities.includes(a)} disabled={unavailable || held} onChange={() => toggle(a)} />
                    <span className="min-w-0 break-words">{KNOWN_ACTIONS.has(a) ? actionLabel(a) : actionName(a)}</span>
                  </label>
                );
              })}
            </div>
            {!online && <p className="text-xs text-fg-subtle">{state.networkState === 'unavailable' ? t('projects.code.proxyDown') : t('projects.code.noProxy')}</p>}
          </fieldset>
          {needsDomains(state, capabilities) && (
            <label className="flex flex-col gap-1 text-sm">{t('projects.code.sites')}
              <Input value={domains} disabled={held} onChange={(e) => setDomains(e.target.value)} placeholder="registry.npmjs.org, pypi.org" aria-label={t('projects.code.sites')} />
              <span className="text-xs text-fg-subtle">{t('projects.code.sitesHint')}</span>
            </label>
          )}
        </div>
      )}
      <form className="composer forced-outline" data-code-box="" onSubmit={(e) => { e.preventDefault(); void start(); }}>
        {held && busy !== 'start' && live
          ? <p role="status" className="code-box-busy">{t(waits ? 'projects.code.boxWaits' : 'projects.code.boxWorks')} {t('projects.code.onePerProject')}
              {task?.id !== live.id && <button type="button" onClick={() => goPath('code', project.id, live.id)}>{t('projects.code.openTask')}</button>}</p>
          : <Textarea value={prompt} maxLength={8000} rows={2} disabled={noRepositories || held} onChange={(e) => setPrompt(e.target.value)}
              onKeyDown={(e) => { if (composerKeyAction({ key: e.key, shiftKey: e.shiftKey, metaKey: e.metaKey, ctrlKey: e.ctrlKey, isComposing: e.nativeEvent.isComposing }, sendKey) === 'send') { e.preventDefault(); void start(); } }}
              aria-label={t('projects.code.whatAria')} placeholder={placeholder} />}
        <div className="comp-row">
          <span className="code-pick"><Folder aria-hidden strokeWidth={1.6} />
            <select value={project.id} disabled={!!busy} aria-label={t('projects.code.project')} onChange={(e) => onProject(e.target.value)}>{projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}</select>
            <ChevronDown aria-hidden /></span>
          {!noHarnesses && <span className="code-pick">
            <select value={activeHarness} disabled={held} aria-label={t('projects.code.assistant')} onChange={(e) => setHarness(e.target.value)}>{state.harnesses.map((h) => <option key={h.id} value={h.id}>{harnessLabel(h)}</option>)}</select>
            <ChevronDown aria-hidden /></span>}
          <button type="button" className="chip-btn" aria-expanded={options} aria-controls={options ? 'code-options' : undefined} aria-label={t('projects.code.options')} onClick={() => setOptions(!options)}>
            <SlidersHorizontal className="i s" aria-hidden strokeWidth={1.6} /><span className="code-options-word">{t('projects.code.options')}</span></button>
          <span className="sp" />
          {stoppable
            ? <button type="button" className="send stop" aria-label={t('projects.code.stopThis')} title={t('projects.code.stopThis')} disabled={!!busy} onClick={() => onStop(stoppable)}><Square className="i s" aria-hidden /></button>
            : <button type="submit" className="send" aria-label={busy === 'start' ? t('projects.code.starting') : t('projects.code.startTask')} title={t('projects.code.startTask')} aria-describedby={noHarnesses ? 'code-no-harness-note' : undefined} disabled={!ready}><ArrowUp className="i" aria-hidden /></button>}
        </div>
      </form>
      <p className={state.sandboxed ? 'code-box-foot' : 'code-box-foot text-danger'}>
        {state.sandboxed ? (online && needsDomains(state, capabilities) && domainList(domains).length > 0 ? t('projects.code.sandboxNet') : t('projects.code.sandboxNone')) : t('projects.code.noSandbox')}
        {!state.sandboxed && <> <span className="text-fg-subtle">{t('projects.code.technical')} <code>CODE_HARNESS_ENDPOINT</code></span></>}
      </p>
    </div>
  );
}
