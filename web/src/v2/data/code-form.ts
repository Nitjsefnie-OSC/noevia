import { useCallback, useContext, useEffect, useState } from 'react';
import { PLANNER_PREPARATION, type CodeAction, type CodeState } from '../../shared/code/api';
import { effectivePreparationId, offeredPreparations } from '../../shared/code-panel-copy';
import { domainList, needsDomains, needsNetwork } from '../lib/code-tab-model';
import { readPref, writePref } from '../lib/persist';
import { AGAIN, useVisibleInterval } from '../lib/poll';
import { HeldHash } from '../shell/routes';
import { useDraft } from './chat-draft';
import type { CodeProject } from './code-project';
import { fetchNovieDiary } from './novie-diary';
import { SessionContext } from './session';

/** What he chose for tasks in one project, kept on this device for his account. A choice he never made is absent and follows the server's default.
 *  The way out to the network and its sites are for one task: a task reaches them without asking, so they are never kept, and never taken from what is stored. */
interface Choices { repository?: string; harness?: string; preparation?: string; readPlan?: boolean; capabilities?: CodeAction[]; domains?: string }

/** Only what the server still offers comes back from the device: a permission that is not in its list is never sent. */
function kept(value: unknown): Choices {
  const v = (value && typeof value === 'object' && !Array.isArray(value) ? value : {}) as Record<string, unknown>;
  const text = (k: string) => (typeof v[k] === 'string' ? (v[k] as string) : undefined);
  return { repository: text('repository'), harness: text('harness'), preparation: text('preparation'), domains: text('domains'), readPlan: typeof v.readPlan === 'boolean' ? v.readPlan : undefined,
    capabilities: Array.isArray(v.capabilities) ? v.capabilities.filter((x): x is CodeAction => typeof x === 'string') : undefined };
}

const forOneTask = (c: Choices): Choices => ({ ...c, domains: undefined, capabilities: c.capabilities?.filter((a) => a !== 'network') });

/** What the box holds and what is sent from it. No look: surfaces/CodeBox.tsx and CodeChoices.tsx draw it. The draft is the project's, so it outlives a question that takes the box's place. */
export function useCodeForm(projectId: string, state: CodeState, code: CodeProject, onStarted: (taskId: string) => void) {
  const draft = useDraft(`code-${projectId}`);
  const user = useContext(SessionContext)?.user.id ?? '';
  const key = `codeChoices.${user}.${projectId}`;
  const [choices, setChoices] = useState<Choices>(() => forOneTask(kept(readPref<unknown>(key, null))));
  const choose = (patch: Choices) => { const next = { ...choices, ...patch }; setChoices(next); writePref(key, forOneTask(next)); };
  const [pausedNow, setPausedNow] = useState(false);
  // With the Diary open to Novie the server starts no task, and the reason belongs here before anything is typed. Asked when the page opens, on coming back from
  // Settings (where the switch is), when the project's own answers change about it, and again while it is so.
  const under = useContext(HeldHash) !== null;
  const ask = useCallback(() => fetchNovieDiary().then((d) => setPausedNow(d.jobsPaused), () => undefined), []);
  useEffect(() => { if (!under) void ask(); }, [under, code.paused, ask]);
  useVisibleInterval(pausedNow, ask, AGAIN.ms);
  const online = state.network === true;
  const offered = offeredPreparations(state.promptPreparation);
  const preparation = effectivePreparationId(offered, choices.preparation ?? 'direct');
  const readPlan = choices.readPlan ?? true;
  const domains = choices.domains ?? '';
  const capabilities = (choices.capabilities ?? state.defaultCapabilities ?? []).filter((a) => state.capabilities.includes(a));
  const repository = state.repositories.some((r) => r.id === choices.repository) ? choices.repository! : state.repositories[0]?.id ?? '';
  const harness = state.harnesses.some((h) => h.id === choices.harness) ? choices.harness! : state.harnesses[0]?.id ?? '';
  const asksSites = needsDomains(state, capabilities);
  const sites = asksSites ? domainList(domains) : [];
  // While a task is at work the next one can be written and set up, not started. Only a start that is on its way holds the choices.
  const held = code.busy === 'start';
  const ready = !!draft.text.trim() && !!repository && !!harness && !code.running && !code.busy;
  const start = async () => {
    if (!ready) return;
    const id = await code.start({
      repository, prompt: draft.text, capabilities: capabilities.filter((a) => online || !needsNetwork(a)), harness, promptPreparation: preparation,
      ...(preparation === PLANNER_PREPARATION && readPlan ? { approvePlan: true } : {}), domains: sites,
    });
    if (id) { draft.clear(); setChoices(forOneTask); onStarted(id); }
  };
  return {
    text: draft.text, setText: draft.setText, choose, repository, harness, preparation, readPlan, capabilities, domains, online, offered, held, ready, start,
    toggle: (a: CodeAction) => choose({ capabilities: capabilities.includes(a) ? capabilities.filter((x) => x !== a) : [...capabilities, a] }),
    paused: pausedNow || code.paused, noRepositories: state.repositories.length === 0, noHarnesses: state.harnesses.length === 0, asksSites, sites,
    /** The next task has a way out: chosen, or open through the sites an installation needs. */
    network: sites.length > 0 || (online && capabilities.includes('network')),
  };
}
export type CodeForm = ReturnType<typeof useCodeForm>;
