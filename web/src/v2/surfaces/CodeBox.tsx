import { useState } from 'react';
import { ArrowUp, ChevronDown } from 'lucide-react';
import { PLANNER_PREPARATION, type CodeState } from '../../shared/code/api';
import { composerKeyAction, useAccountPreferences } from '../../shared/user-preferences';
import type { Project } from '../../shared/types';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import type { CodeForm } from '../data/code-form';
import { KNOWN_ACTIONS, actionLabel } from '../lib/task-model';
import { actionName, codePaused, harnessLabel, needsNetwork, prepWords } from '../lib/code-tab-model';
import { openSettingsPage } from '../shell/settings-nav';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

/** Why no task starts, in plain words, and the way to the switch. */
export function PausedNotice() {
  const t = useT();
  return <p role="status" data-code-paused="" className="code-box-note">{codePaused()} <button type="button" onClick={() => openSettingsPage('Account')}>{t('projects.code.pausedOpen')}</button></p>;
}

/** The message box: what to do, in which project, by which assistant; the rest under Options. While a task works it can be written in, not sent. */
export function CodeBox({ project, projects, state, form, busy, placeholder, note, onProject, onWriting }: {
  project: Project; projects: Project[]; state: CodeState; form: CodeForm; busy: string; placeholder: string;
  /** A quiet line over the text: another task is at work. */
  note?: React.ReactNode; onProject: (id: string) => void; onWriting: (writing: boolean) => void;
}) {
  const t = useT();
  const { sendKey } = useAccountPreferences();
  const [options, setOptions] = useState(false);
  const f = form;
  return (
    <>
      {f.paused && <PausedNotice />}
      {f.noRepositories && <p role="status" className="code-box-note">{t('projects.code.noRepos')} {t('projects.code.technical')} <code>CODE_REPOS</code></p>}
      {f.noHarnesses && (
        <p id="code-no-harness-note" role="status" data-code-no-harness="" className="code-box-note">{t('projects.code.assistantColon')} {t('projects.code.noHarness')}.{' '}
          <a href="#/settings/agent-providers" onClick={(e) => { e.preventDefault(); openSettingsPage('agent-providers'); }}>{t('projects.code.noHarnessSetup')}</a></p>
      )}
      {!state.sandboxed && <p className="code-box-note" data-warn="">{t('projects.code.noSandbox')} {t('projects.code.technical')} <code>CODE_HARNESS_ENDPOINT</code></p>}
      <form className="composer forced-outline" data-code-box="" onSubmit={(e) => { e.preventDefault(); void f.start(); }}>
        {options && <Options state={state} form={f} />}
        {note}
        <Textarea value={f.text} maxLength={8000} rows={1} disabled={f.noRepositories || busy === 'start'} onFocus={() => onWriting(true)} onBlur={() => onWriting(false)} onChange={(e) => f.setText(e.target.value)}
          onKeyDown={(e) => { if (composerKeyAction({ key: e.key, shiftKey: e.shiftKey, metaKey: e.metaKey, ctrlKey: e.ctrlKey, isComposing: e.nativeEvent.isComposing }, sendKey) === 'send') { e.preventDefault(); void f.start(); } }}
          aria-label={t('projects.code.whatAria')} placeholder={placeholder} />
        <div className="comp-row">
          <span className="code-pick"><select value={project.id} disabled={!!busy} aria-label={t('projects.code.project')} onChange={(e) => onProject(e.target.value)}>{projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}</select><ChevronDown aria-hidden /></span>
          {state.harnesses.length > 1 && <span className="code-pick"><select value={f.harness} disabled={f.held} aria-label={t('projects.code.assistant')} onChange={(e) => f.setHarness(e.target.value)}>{state.harnesses.map((h) => <option key={h.id} value={h.id}>{harnessLabel(h)}</option>)}</select><ChevronDown aria-hidden /></span>}
          <button type="button" className="code-word" aria-expanded={options} aria-controls={options ? 'code-options' : undefined} onClick={() => setOptions(!options)}>{t('projects.code.options')}</button>
          <span className="sp" />
          <button type="submit" className="send" aria-label={busy === 'start' ? t('projects.code.starting') : t('projects.code.startTask')} title={t('projects.code.startTask')} aria-describedby={f.noHarnesses ? 'code-no-harness-note' : undefined} disabled={!f.ready}><ArrowUp className="i" aria-hidden /></button>
        </div>
      </form>
    </>
  );
}

function Options({ state, form: f }: { state: CodeState; form: CodeForm }) {
  const t = useT();
  return (
    <div id="code-options" className="code-options">
      <label>{t('projects.code.repository')}
        <select value={f.repository} disabled={f.noRepositories || f.held} onChange={(e) => f.setRepository(e.target.value)} aria-label={t('projects.code.repository')}>{state.repositories.map((r) => <option key={r.id} value={r.id}>{r.id}</option>)}</select>
      </label>
      {state.harnesses.length === 1 && (
        <label>{t('projects.code.assistant')}
          <select value={f.harness} disabled={f.held} onChange={(e) => f.setHarness(e.target.value)} aria-label={t('projects.code.assistant')}>{state.harnesses.map((h) => <option key={h.id} value={h.id}>{harnessLabel(h)}</option>)}</select>
        </label>
      )}
      {f.offered.length > 0 && (
        <div>
          <label>{t('projects.code.prepares')}
            <select value={f.preparation} disabled={f.held} onChange={(e) => f.setPreparation(e.target.value)} aria-label={t('projects.code.prepares')}>{f.offered.map((m) => <option key={m.id} value={m.id}>{prepWords(m).label}</option>)}</select>
          </label>
          <p>{prepWords(state.promptPreparation.find((m) => m.id === f.preparation)).reason}</p>
          {f.preparation === PLANNER_PREPARATION && <label className="code-check"><input type="checkbox" checked={f.reviewPlan} disabled={f.held} onChange={(e) => f.setReviewPlan(e.target.checked)} /> {t('projects.code.readPlan')}</label>}
        </div>
      )}
      <fieldset>
        <legend>{t('projects.code.mayDo')}</legend>
        <p>{t('projects.code.mayDoHint')}</p>
        <div className="code-checks">
          {state.capabilities.map((a) => {
            const unavailable = !f.online && needsNetwork(a);
            return <label key={a} className="code-check"><input type="checkbox" checked={!unavailable && f.capabilities.includes(a)} disabled={unavailable || f.held} onChange={() => f.toggle(a)} /><span>{KNOWN_ACTIONS.has(a) ? actionLabel(a) : actionName(a)}</span></label>;
          })}
        </div>
        {!f.online && <p>{state.networkState === 'unavailable' ? t('projects.code.proxyDown') : t('projects.code.noProxy')}</p>}
      </fieldset>
      {f.asksSites && (
        <label>{t('projects.code.sites')}
          <Input value={f.domains} disabled={f.held} onChange={(e) => f.setDomains(e.target.value)} placeholder="registry.npmjs.org, pypi.org" aria-label={t('projects.code.sites')} />
          <span>{t('projects.code.sitesHint')}</span>
        </label>
      )}
      {state.sandboxed && <p>{f.sitesNamed ? t('projects.code.sandboxNet') : t('projects.code.sandboxNone')}</p>}
    </div>
  );
}
