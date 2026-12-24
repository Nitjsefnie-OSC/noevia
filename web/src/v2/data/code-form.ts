import { useEffect, useState } from 'react';
import { PLANNER_PREPARATION, type CodeAction, type CodeState } from '../../shared/code/api';
import { effectivePreparationId, offeredPreparations } from '../../shared/code-panel-copy';
import { domainList, needsDomains, needsNetwork } from '../lib/code-tab-model';
import { useDraft } from './chat-draft';
import type { CodeProject } from './code-project';
import { fetchNovieDiary } from './novie-diary';

/** What the box holds and what is sent from it. No look: surfaces/CodeBox.tsx draws it. The draft is the project's, so it outlives a question that takes the box's place. */
export function useCodeForm(projectId: string, state: CodeState, code: CodeProject, onStarted: (taskId: string) => void) {
  const draft = useDraft(`code-${projectId}`);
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
  const online = state.network === true;
  const offered = offeredPreparations(state.promptPreparation);
  const prep = effectivePreparationId(offered, preparation);
  const noRepositories = state.repositories.length === 0;
  const noHarnesses = state.harnesses.length === 0;
  const activeHarness = state.harnesses.some((h) => h.id === harness) ? harness : (state.harnesses[0]?.id ?? '');
  const held = code.running || !!code.busy;
  const ready = !!draft.text.trim() && !!repository && !noHarnesses && !held;
  const start = async () => {
    if (!ready) return;
    const id = await code.start({
      repository, prompt: draft.text, capabilities: capabilities.filter((a) => online || !needsNetwork(a)), harness: activeHarness, promptPreparation: prep,
      ...(prep === PLANNER_PREPARATION && reviewPlan ? { approvePlan: true } : {}), domains: domainList(domains),
    });
    if (id) { draft.clear(); onStarted(id); }
  };
  return {
    text: draft.text, setText: draft.setText, repository, setRepository, capabilities, domains, setDomains, harness: activeHarness, setHarness, preparation: prep, setPreparation, reviewPlan, setReviewPlan,
    toggle: (a: CodeAction) => setCapabilities((list) => (list.includes(a) ? list.filter((x) => x !== a) : [...list, a])),
    paused: pausedNow || code.paused, online, offered, noRepositories, noHarnesses, held, ready, start,
    asksSites: needsDomains(state, capabilities), sitesNamed: online && needsDomains(state, capabilities) && domainList(domains).length > 0,
  };
}
export type CodeForm = ReturnType<typeof useCodeForm>;
