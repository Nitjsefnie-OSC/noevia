import { useState, type ReactNode } from 'react';
import { Check, ChevronDown, ChevronRight, Folder } from 'lucide-react';
import { PLANNER_PREPARATION, type CodeAction, type CodeState } from '../../shared/code/api';
import type { Project } from '../../shared/types';
import { ChoiceSheet } from '../components/ChoiceSheet';
import { Input } from '../components/ui/input';
import type { CodeForm } from '../data/code-form';
import { actionName, harnessLabel, needsNetwork, prepWords, wayOut } from '../lib/code-tab-model';
import { KNOWN_ACTIONS, actionLabel } from '../lib/task-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

const nameOf = (a: CodeAction): string => (KNOWN_ACTIONS.has(a) ? actionLabel(a) : actionName(a));

/** `titled`: the sheet itself has this name; on a phone it stands above it already. */
function Group({ name, titled, children }: { name: string; titled?: boolean; children: ReactNode }) {
  return <div role="group" aria-label={name} data-titled={titled ? '' : undefined} className="choice-group"><p aria-hidden="true">{name}</p>{children}</div>;
}
const Row = ({ name, on, held = false, onPick, ...rest }: { name: string; on: boolean; held?: boolean; onPick: () => void } & Record<`data-${string}`, string>) => (
  <button type="button" {...rest} aria-pressed={on} disabled={held} onClick={onPick}><span dir="auto">{name}</span>{on && <Check aria-hidden strokeWidth={1.75} />}</button>
);

/** What the task works in: a folder registered on this server, under its real name. Chat projects come here once the server can bring one in, above the folders. Under which
 *  project the task is listed is not where it works: one quiet line at the end, with a choice of its own. */
export function FolderChoice({ state, form: f, project, projects, onProject, open, onOpen, big = false }: {
  state: CodeState; form: CodeForm; project: Project; projects: Project[]; onProject: (id: string) => void; open: boolean; onOpen: (open: boolean) => void;
  /** Under the question in the middle of the page, not in the box. */
  big?: boolean;
}) {
  const t = useT();
  const [under, setUnder] = useState(false);
  const show = (o: boolean) => { if (!o) setUnder(false); onOpen(o); };
  if (state.repositories.length === 0) return null;
  const now = f.repository || t('projects.code.start.choose');
  const sheet = (
    <ChoiceSheet title={t(under ? 'projects.code.start.whichProject' : 'projects.code.start.where')} open={open} onOpen={show} align={big ? 'center' : 'start'}
      trigger={<button type="button" data-code-folder-choice="" data-empty={f.repository ? undefined : ''} className={big ? 'code-where' : 'code-word'} aria-label={`${t('projects.code.start.where')}: ${now}`}>
        <Folder aria-hidden strokeWidth={1.6} /><span dir="auto">{now}</span>{big ? <ChevronRight aria-hidden strokeWidth={1.75} /> : <ChevronDown aria-hidden strokeWidth={1.75} />}</button>}>
      {under ? (
        <Group titled name={t('projects.code.start.whichProject')}>
          {projects.map((p) => <Row key={p.id} data-listed-under={p.id} name={p.name} on={p.id === project.id} held={f.held} onPick={() => { if (p.id === project.id) { setUnder(false); return; } show(false); f.takeTo(p.id); onProject(p.id); }} />)}
        </Group>
      ) : (
        <>
          <Group name={t('projects.code.start.folders')}>
            {state.repositories.map((r) => <Row key={r.id} data-folder={r.id} name={r.id} on={r.id === f.repository} held={f.held} onPick={() => { f.chooseFolder(r.id); show(false); }} />)}
          </Group>
          {projects.length > 1 && <button type="button" data-under="" className="choice-more" disabled={f.held} onClick={() => setUnder(true)}><span dir="auto">{t('projects.code.start.under', { project: project.name })}</span><ChevronRight aria-hidden strokeWidth={1.75} /></button>}
        </>
      )}
    </ChoiceSheet>
  );
  if (!big || projects.length < 2) return sheet;
  // What the project shares goes along with the task, so the start names it.
  return <>{sheet}<button type="button" data-start-under="" className="code-under" disabled={f.held} onClick={() => { setUnder(true); onOpen(true); }}><span dir="auto">{t('projects.code.start.under', { project: project.name })}</span></button></>;
}

/** What the task may do, said in a few words on its button; behind it each permission, the sites, and how the task is prepared where there is a choice. */
export function MayChoice({ state, form: f }: { state: CodeState; form: CodeForm }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const sent = f.capabilities.filter((a) => f.online || !needsNetwork(a));
  const reads = sent.length > 0 && sent.every((a) => a === 'read_repository');
  // The button also says that the next task has a way out, and where to.
  const out = f.network ? wayOut(f.sites) : '';
  const allowed = (a: CodeAction): string => {
    if (!f.online && needsNetwork(a)) return t(state.networkState === 'unavailable' ? 'projects.code.may.notNow' : 'projects.code.may.notHere');
    // The server lets a task reach the sites he names without asking, and no others (code-actions `decide`, the grant in code-harness `claim`). An installation
    // with a named site opens the same way, also with the network itself off.
    if (a === 'network' && f.sites.length > 0) return t('projects.code.may.named');
    // With nothing allowed at all the server refuses nothing: it asks each time (code-actions `decide`).
    if (sent.length === 0) return t('projects.code.may.asks');
    if (!f.capabilities.includes(a)) return t('projects.code.may.never');
    if (a === 'network') return t('projects.code.may.unnamed');
    return t(a === 'read_repository' ? 'projects.code.may.yes' : 'projects.code.may.asks');
  };
  return (
    <ChoiceSheet title={t('projects.code.mayDo')} open={open} onOpen={setOpen}
      trigger={<button type="button" data-code-may="" data-out={out ? '' : undefined} className="code-word"><span>{t(reads ? 'projects.code.may.onlyReads' : 'projects.code.may.asksFirst')}{out && ` · ${out}`}</span><ChevronDown aria-hidden strokeWidth={1.75} /></button>}>
      <Group titled name={t('projects.code.mayDo')}>
        {state.capabilities.map((a) => {
          const off = !f.online && needsNetwork(a);
          return <button key={a} type="button" role="switch" data-may={a} aria-checked={!off && f.capabilities.includes(a)} disabled={off || f.held} onClick={() => f.toggle(a)}><span>{nameOf(a)}</span><span>{allowed(a)}</span></button>;
        })}
        {f.asksSites && <Input value={f.domains} disabled={f.held} onChange={(e) => f.choose({ domains: e.target.value })} placeholder="registry.npmjs.org, pypi.org" aria-label={t('projects.code.sites')} />}
      </Group>
      {f.offered.length > 1 && (
        <Group name={t('projects.code.prepares')}>
          {f.offered.map((m) => <Row key={m.id} data-prepares={m.id} name={prepWords(m).label} on={m.id === f.preparation} held={f.held} onPick={() => f.choose({ preparation: m.id })} />)}
          {f.preparation === PLANNER_PREPARATION && <button type="button" data-read-plan="" role="switch" aria-checked={f.readPlan} disabled={f.held} onClick={() => f.choose({ readPlan: !f.readPlan })}><span>{t('projects.code.readPlan')}</span><span>{t(f.readPlan ? 'projects.code.may.yes' : 'projects.code.may.no')}</span></button>}
        </Group>
      )}
    </ChoiceSheet>
  );
}

/** Which coding assistant works: only where there is more than one. */
export function AssistantChoice({ state, form: f }: { state: CodeState; form: CodeForm }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  if (state.harnesses.length < 2) return null;
  const now = state.harnesses.find((h) => h.id === f.harness) ?? state.harnesses[0];
  return (
    <ChoiceSheet title={t('projects.code.assistant')} open={open} onOpen={setOpen}
      trigger={<button type="button" data-code-assistant="" className="code-word" aria-label={`${t('projects.code.assistant')}: ${harnessLabel(now)}`}><span>{harnessLabel(now)}</span><ChevronDown aria-hidden strokeWidth={1.75} /></button>}>
      <Group titled name={t('projects.code.assistant')}>
        {state.harnesses.map((h) => <Row key={h.id} data-assistant={h.id} name={harnessLabel(h)} on={h.id === f.harness} held={f.held} onPick={() => { f.choose({ harness: h.id }); setOpen(false); }} />)}
      </Group>
    </ChoiceSheet>
  );
}
