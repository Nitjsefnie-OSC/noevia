import { useState } from 'react';
import { ArrowUp, ChevronDown } from 'lucide-react';
import type { CodeState } from '../../shared/code/api';
import { composerKeyAction, useAccountPreferences } from '../../shared/user-preferences';
import type { Project } from '../../shared/types';
import { Textarea } from '../components/ui/textarea';
import type { CodeForm } from '../data/code-form';
import { codePaused } from '../lib/code-tab-model';
import { openSettingsPage } from '../shell/settings-nav';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { CodeChoices } from './CodeChoices';

/** Why no task starts, in one sentence, and the way to the switch. */
export function PausedNotice() {
  const t = useT();
  return <p role="status" data-code-paused="" className="code-box-note">{codePaused()} <button type="button" onClick={() => openSettingsPage('Service tokens')}>{t('projects.code.pausedOpen')}</button></p>;
}

/** The message box: what to do, in which project; the choices behind one word. While a task works it can be written in, not sent. Over it stands only what is wrong. */
export function CodeBox({ project, projects, state, form: f, busy, placeholder, note, onProject, onWriting }: {
  project: Project; projects: Project[]; state: CodeState; form: CodeForm; busy: string; placeholder: string;
  /** A quiet line over the text: another task is at work. */
  note?: React.ReactNode; onProject: (id: string) => void; onWriting: (writing: boolean) => void;
}) {
  const t = useT();
  const { sendKey } = useAccountPreferences();
  const [choices, setChoices] = useState(false);
  // Closed, the word still says that the next task has a way out, and where to.
  const out = f.network && !choices ? `${t('projects.code.may.network')}${f.sites.length === 0 ? '' : `: ${f.sites.length === 1 ? f.sites[0] : t.plural('projects.code.sitesCount', f.sites.length)}`}` : '';
  return (
    <>
      {f.paused && <PausedNotice />}
      {f.noRepositories && <p role="status" className="code-box-note">{t('projects.code.noRepos')}</p>}
      {f.noHarnesses && (
        <p id="code-no-harness-note" role="status" data-code-no-harness="" className="code-box-note">{t('projects.code.noHarness')}{' '}
          <a href="#/settings/agent-providers" onClick={(e) => { e.preventDefault(); openSettingsPage('agent-providers'); }}>{t('projects.code.pausedOpen')}</a></p>
      )}
      {!state.sandboxed && <p className="code-box-note" data-warn="">{t('projects.code.noSandbox')}</p>}
      {choices && <CodeChoices state={state} form={f} />}
      <form className="composer forced-outline" data-code-box="" onSubmit={(e) => { e.preventDefault(); void f.start(); }}>
        {note}
        <Textarea value={f.text} maxLength={8000} rows={1} disabled={f.noRepositories || busy === 'start'} onFocus={() => onWriting(true)} onBlur={() => onWriting(false)} onChange={(e) => f.setText(e.target.value)}
          onKeyDown={(e) => { if (composerKeyAction({ key: e.key, shiftKey: e.shiftKey, metaKey: e.metaKey, ctrlKey: e.ctrlKey, isComposing: e.nativeEvent.isComposing }, sendKey) === 'send') { e.preventDefault(); void f.start(); } }}
          aria-label={t('projects.code.whatAria')} placeholder={placeholder} />
        <div className="comp-row">
          <span className="code-pick"><select value={project.id} disabled={!!busy} aria-label={t('projects.code.project')} onChange={(e) => onProject(e.target.value)}>{projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}</select><ChevronDown aria-hidden /></span>
          <button type="button" className="code-word" data-out={out ? '' : undefined} aria-expanded={choices} aria-controls={choices ? 'code-choices' : undefined} onClick={() => setChoices(!choices)}>{t('projects.code.options')}{out && ` · ${out}`}</button>
          <span className="sp" />
          <button type="submit" className="send" aria-label={busy === 'start' ? t('projects.code.starting') : t('projects.code.startTask')} title={t('projects.code.startTask')} aria-describedby={f.noHarnesses ? 'code-no-harness-note' : undefined} disabled={!f.ready}><ArrowUp className="i" aria-hidden /></button>
        </div>
      </form>
    </>
  );
}
