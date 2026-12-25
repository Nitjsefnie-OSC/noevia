import { useContext, useState } from 'react';
import { PLANNER_PREPARATION, type CodeAction, type CodeState, type StartTask } from '../../shared/code/api';
import { effectivePreparationId, offeredPreparations } from '../../shared/code-panel-copy';
import { domainList, needsDomains, needsNetwork } from '../lib/code-tab-model';
import { readPref, writePref } from '../lib/persist';
import { useDraft } from './chat-draft';
import { CODE_DRAFT, nextOldDraft, takeDraft, takeOldDraft } from './code-draft';
import { rememberStart } from './code-again';
import { keepFolder, lastFolder } from './code-folder';
import type { CodeProject } from './code-project';
import { SessionContext } from './session';

/** What he chose for tasks in one project, kept on this device for his account. A choice he never made is absent and follows the server's default.
 *  The way out to the network and its sites are for one task: a task reaches them without asking, so they are never kept, and never taken from what is stored. */
interface Choices { harness?: string; preparation?: string; readPlan?: boolean; capabilities?: CodeAction[]; domains?: string }

/** Only what the server still offers comes back from the device: a permission that is not in its list is never sent. */
function kept(value: unknown): Choices {
  const v = (value && typeof value === 'object' && !Array.isArray(value) ? value : {}) as Record<string, unknown>;
  const text = (k: string) => (typeof v[k] === 'string' ? (v[k] as string) : undefined);
  return { harness: text('harness'), preparation: text('preparation'), domains: text('domains'), readPlan: typeof v.readPlan === 'boolean' ? v.readPlan : undefined,
    capabilities: Array.isArray(v.capabilities) ? v.capabilities.filter((x): x is CodeAction => typeof x === 'string') : undefined };
}

const forOneTask = (c: Choices): Choices => ({ ...c, domains: undefined, capabilities: c.capabilities?.filter((a) => a !== 'network') });

/** What the box holds and what is sent from it. No look: surfaces/CodeBox.tsx and CodeChoices.tsx draw it. There is one draft for the next task, wherever he writes it: it outlives a question
 *  that takes the box's place, and a change of the project it is listed under. */
export function useCodeForm(projectId: string, state: CodeState, code: CodeProject, onStarted: (taskId: string) => void) {
  const user = useContext(SessionContext)?.user.id ?? '';
  const draft = useDraft(CODE_DRAFT, () => takeOldDraft(user));
  // Text from before the update that is not in the box yet: offered while the box is empty.
  const old = draft.text.trim() ? null : nextOldDraft(user);
  const keyOf = (id: string) => `codeChoices.${user}.${id}`;
  const key = keyOf(projectId);
  const [folder, setFolder] = useState(() => lastFolder(user));
  const [choices, setChoices] = useState<Choices>(() => forOneTask(kept(readPref<unknown>(key, null))));
  const choose = (patch: Choices) => { const next = { ...choices, ...patch }; setChoices(next); writePref(key, forOneTask(next)); };
  const online = state.network === true;
  const offered = offeredPreparations(state.promptPreparation);
  const preparation = effectivePreparationId(offered, choices.preparation ?? 'direct');
  const readPlan = choices.readPlan ?? true;
  const domains = choices.domains ?? '';
  const capabilities = (choices.capabilities ?? state.defaultCapabilities ?? []).filter((a) => state.capabilities.includes(a));
  // The one he used last, or the only one there is. Of several he never used, none is taken for him.
  const repository = state.repositories.some((r) => r.id === folder) ? folder : state.repositories.length === 1 ? state.repositories[0].id : '';
  const harness = state.harnesses.some((h) => h.id === choices.harness) ? choices.harness! : state.harnesses[0]?.id ?? '';
  const asksSites = needsDomains(state, capabilities);
  const sites = asksSites ? domainList(domains) : [];
  // While a task is at work the next one can be written and set up, not started. Only a start that is on its way holds the choices.
  const held = code.busy === 'start';
  const could = !!draft.text.trim() && !!harness && !code.running && !code.busy;
  const ready = could && !!repository;
  const start = async () => {
    if (!ready) return;
    const body: StartTask = {
      repository, prompt: draft.text, capabilities: capabilities.filter((a) => online || !needsNetwork(a)), harness, promptPreparation: preparation,
      ...(preparation === PLANNER_PREPARATION && readPlan ? { approvePlan: true } : {}), domains: sites,
    };
    const id = await code.start(body);
    if (id) { rememberStart(user, id, body); draft.clear(); setChoices(forOneTask); onStarted(id); }
  };
  return {
    text: draft.text, setText: draft.setText, older: old && { text: old.text.trim(), take: () => { takeDraft(user, old); draft.setText(old.text); } }, choose, repository, chooseFolder: (id: string) => { setFolder(id); keepFolder(user, id); },
    /** The task is to be listed under another project: what he sees in the box goes along. */
    takeTo: (id: string) => writePref(keyOf(id), forOneTask(choices)),
    harness, preparation, readPlan, capabilities, domains, online, offered, held, ready, start,
    /** Everything is there but the folder, and there is one to choose. */
    needsFolder: could && !repository && state.repositories.length > 0,
    toggle: (a: CodeAction) => choose({ capabilities: capabilities.includes(a) ? capabilities.filter((x) => x !== a) : [...capabilities, a] }),
    paused: code.paused, noRepositories: state.repositories.length === 0, noHarnesses: state.harnesses.length === 0, asksSites, sites,
    /** The next task has a way out: chosen, or open through the sites an installation needs. */
    network: sites.length > 0 || (online && capabilities.includes('network')),
  };
}
export type CodeForm = ReturnType<typeof useCodeForm>;
