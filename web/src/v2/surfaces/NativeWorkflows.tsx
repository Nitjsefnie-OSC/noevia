import { HeldHash, modelsModalHash, parseHash } from '../shell/routes';
import { useIsMobile } from '../lib/use-mobile';
import { useCallback, useContext, useEffect, useRef, useState } from 'react';
import { AlertCircle, CheckCircle2, CalendarClock, CircleSlash, Clock, LayoutTemplate, MinusCircle, Pencil, Play, Plus, RefreshCw, Trash2, XCircle } from 'lucide-react';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { cn } from '../lib/utils';
import { t, tPlural } from '../i18n';
import { formatDateTime } from '../i18n/format';
import '../i18n/agents';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import { Switch } from '../components/ui/switch';
import { FlowTriggers, describeCron } from './NativeWorkflowTriggers';
import { FlowDraftDialog, FOOTER, Leaves, namer } from './NativeWorkflowDraft';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from '../components/ui/alert-dialog';
import {
  FlowsApiError,
  cancelFlowRun,
  createFlow,
  deleteFlow,
  listFlowRuns,
  listFlows,
  readFlowDefinition,
  readFlowRun,
  reviewFlow,
  runFlow,
  saveFlow,
  setFlowEnabled,
  type Flow,
  type FlowDraft,
  type FlowRun,
  type FlowRunState,
  type FlowStepRun,
  type FlowStepState,
} from '../data/flows-api';
import { FlowStarters } from './NativeWorkflowStarters';
import { message } from './native-workflow-error';

const POLL_MS = 2000;
const going = (state: FlowRunState) => state === 'queued' || state === 'running';

/** What the editor starts from: small, safe, and runs without any input. */
const example = () => ({
  name: t('agents.flows.example.name'),
  description: t('agents.flows.example.description'),
  steps: [
    { id: 'check', name: t('agents.flows.example.name'), kind: 'system_check' },
    { id: 'note', name: t('agents.flows.example.note'), kind: 'notify', title: t('agents.flows.example.name'), body: '{{steps.check}}' },
  ],
});

const STATE_LABEL: Record<FlowRunState | FlowStepState, () => string> = {
  queued: () => t('agents.flows.state.queued'),
  running: () => t('agents.flows.state.running'),
  succeeded: () => t('agents.flows.state.succeeded'),
  failed: () => t('agents.flows.state.failed'),
  skipped: () => t('agents.flows.state.skipped'),
  cancelled: () => t('agents.flows.state.cancelled'),
  interrupted: () => t('agents.flows.state.interrupted'),
};

const TRIGGER_LABEL: Record<string, () => string> = {
  manual: () => t('agents.flows.trigger.manual'),
  schedule: () => t('agents.flows.trigger.schedule'),
  webhook: () => t('agents.flows.trigger.webhook'),
};

/** What starts a workflow on its own, in words. Empty when it only runs by hand. */
function automatic(flow: Flow): string {
  if (!flow.schedule && !flow.hasHook) return '';
  if (!flow.enabled) return t('agents.flows.auto.off');
  const next = flow.schedule?.nextRunAt;
  return [next ? t('agents.flows.next', { when: formatDateTime(next) }) : '', flow.hasHook ? t('agents.flows.auto.hook') : '']
    .filter(Boolean)
    .join(' · ');
}

function StateIcon({ state }: { state: FlowRunState | FlowStepState }) {
  if (state === 'succeeded') return <CheckCircle2 className="i text-success" aria-hidden="true" />;
  if (state === 'failed') return <XCircle className="i text-danger" aria-hidden="true" />;
  if (state === 'skipped') return <MinusCircle className="i text-fg-subtle" aria-hidden="true" />;
  if (state === 'cancelled' || state === 'interrupted') return <CircleSlash className="i text-warning" aria-hidden="true" />;
  return <Clock className="i text-warning" aria-hidden="true" />;
}

// The server's sentences are shown as they come; the browser's own ("Failed to fetch", "HTTP 502") are not.
/** One opening of the editor. `token` ties a late answer to the editor that asked, `was` is what would be lost. */
type Editing = { token: number; id: string | null; text: string; was: string; error: string; busy: boolean; discarding: boolean; schedule?: FlowDraft['schedule']; review?: FlowDraft };

/** The Workflows page when Noevia runs its workflows itself (`nativeWorkflows`). */
export function NativeWorkflowsSurface() {
  const [flows, setFlows] = useState<Flow[] | null>(null);
  const [runs, setRuns] = useState<FlowRun[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [openRun, setOpenRun] = useState<string | null>(null);
  const [steps, setSteps] = useState<FlowStepRun[]>([]);
  const [loadError, setLoadError] = useState<{ status: number; text: string } | null>(null);
  const [notice, setNotice] = useState<{ tone: 'info' | 'error'; text: string } | null>(null);
  const [asking, setAsking] = useState<{ flow: Flow; values: Record<string, string> } | null>(null);
  const [starting, setStarting] = useState<string | null>(null);
  const [editing, setEditing] = useState<Editing | null>(null);
  const [deleting, setDeleting] = useState<Flow | null>(null);
  const [timing, setTiming] = useState<string | null>(null);
  const [starters, setStarters] = useState(false);
  const [describing, setDescribing] = useState(false);
  const [confirmStop, setConfirmStop] = useState<FlowRun | null>(null);
  const [stopping, setStopping] = useState<ReadonlySet<string>>(new Set());
  const stopAsked = useRef(new Set<string>());
  // Stops the server refused: the button comes back if the next read still shows the run going.
  const stopRefused = useRef(new Set<string>());
  const editorSeq = useRef(0);
  const [tick, setTick] = useState(0);
  // Only the newest read may write: a slow answer for an earlier filter or run must not replace it.
  const listSeq = useRef(0);
  const [readDone, setReadDone] = useState(0);
  const reload = useCallback(() => setTick((n) => n + 1), []);

  useEffect(() => {
    const seq = ++listSeq.current;
    const read = async () => {
      try {
        const [nextFlows, nextRuns] = await Promise.all([listFlows(), listFlowRuns(selected)]);
        // Read after the runs, so an open run's steps are never older than the state shown above them.
        const detail = openRun
          ? await readFlowRun(openRun).then(
            (found) => ({ steps: found.steps, error: '' }),
            (err: unknown) => ({ steps: null, error: message(err) }),
          )
          : null;
        if (seq !== listSeq.current) return;
        setFlows(nextFlows);
        setRuns(nextRuns);
        setLoadError(null);
        if (stopRefused.current.size) {
          // A run this list does not hold (another workflow is picked) is decided by a later read.
          for (const run of nextRuns) if (stopRefused.current.delete(run.id) && going(run.state)) stopAsked.current.delete(run.id);
          setStopping(new Set(stopAsked.current));
        }
        if (detail?.steps) setSteps(detail.steps);
        else if (detail) setNotice({ tone: 'error', text: detail.error });
      } catch (err) {
        if (seq !== listSeq.current) return;
        setLoadError({ status: err instanceof FlowsApiError ? err.status : 0, text: message(err) });
      }
      setReadDone(seq);
    };
    void read();
  }, [selected, openRun, tick]);

  // Runs change on the server: look again while one is going. The wait starts when a read has answered,
  // so a server slower than the interval is still heard.
  const busy = runs.some((r) => going(r.state)) || (flows ?? []).some((f) => f.lastRun && going(f.lastRun.state));
  useEffect(() => {
    if (!busy || readDone !== listSeq.current) return;
    const timer = setTimeout(reload, POLL_MS);
    return () => clearTimeout(timer);
  }, [busy, readDone, selected, openRun, tick, reload]);

  // Back (or any other way off this screen) would drop typed text: stay here and ask. Capture runs
  // before the router's own listeners, so they never see the change.
  const dirty = editing !== null && editing.text !== editing.was;
  const isMobile = useIsMobile();
  // True while this page sits under the Settings dialog.
  const held = useContext(HeldHash) !== null;
  useEffect(() => {
    if (!dirty) return;
    const stay = (event: HashChangeEvent) => {
      // Wider screens keep this page mounted under the Settings dialog, so going there and back loses nothing.
      const next = new URL(event.newURL).hash;
      // On a wide screen an Engine or AI link opens the Settings dialog too.
      const to = parseHash((isMobile ? null : modelsModalHash(next)) ?? next).surface;
      const from = parseHash(new URL(event.oldURL).hash).surface;
      if ((!isMobile || held) && (to === 'settings' || to === 'workflows')) return;
      event.stopImmediatePropagation();
      // From the dialog to another page: close the dialog, so the question is asked where it can be seen.
      if (held && from === 'settings') window.location.replace('#/workflows');
      else window.history.pushState(null, '', event.oldURL);
      setEditing((open) => (open && !open.busy ? { ...open, discarding: true } : open));
    };
    const warn = (event: BeforeUnloadEvent) => { event.preventDefault(); event.returnValue = ''; };
    window.addEventListener('hashchange', stay, true);
    window.addEventListener('beforeunload', warn);
    return () => {
      window.removeEventListener('hashchange', stay, true);
      window.removeEventListener('beforeunload', warn);
    };
  }, [dirty, isMobile, held]);

  const showRun = (id: string | null) => {
    setSteps([]);
    setOpenRun(id);
  };

  const start = async (flow: Flow, values: Record<string, string>) => {
    setStarting(flow.id);
    setNotice(null);
    try {
      const runId = await runFlow(flow.id, values);
      setAsking(null);
      if (selected && selected !== flow.id) setSelected(flow.id);
      showRun(runId);
    } catch (err) {
      setNotice({ tone: 'error', text: message(err) });
    } finally {
      setStarting(null);
      reload();
    }
  };

  const stop = async (run: FlowRun) => {
    setConfirmStop(null);
    if (stopAsked.current.has(run.id)) return;
    stopAsked.current.add(run.id);
    setStopping(new Set(stopAsked.current));
    try {
      await cancelFlowRun(run.id);
    } catch (err) {
      // 409: usually it had just ended, which is what was asked for. The next read says.
      if (err instanceof FlowsApiError && err.status === 409) {
        stopRefused.current.add(run.id);
      } else {
        stopAsked.current.delete(run.id);
        setStopping(new Set(stopAsked.current));
        setNotice({ tone: 'error', text: message(err) });
      }
    }
    reload();
  };

  const patchEditor = (token: number, change: Partial<Editing>) =>
    setEditing((open) => (open?.token === token ? { ...open, ...change } : open));

  const allow = async (flow: Flow, enabled: boolean) => {
    setNotice(null);
    try {
      if (await setFlowEnabled(flow.id, enabled)) setNotice({ tone: 'error', text: t('agents.flows.auto.removed', { name: flow.name }) });
    } catch (err) {
      setNotice({ tone: 'error', text: message(err) });
    }
    reload();
  };

  const edit = async (flow: Flow | null) => {
    setNotice(null);
    const token = ++editorSeq.current;
    const open = (id: string | null, definition: unknown) => {
      const text = JSON.stringify(definition, null, 2);
      setEditing({ token, id, text, was: text, error: '', busy: false, discarding: false });
    };
    if (!flow) {
      open(null, example());
      return;
    }
    try {
      const definition = await readFlowDefinition(flow.id);
      if (token === editorSeq.current) open(flow.id, definition);
    } catch (err) {
      setNotice({ tone: 'error', text: message(err) });
    }
  };

  /** A draft taken to the editor: it stays unsaved, with its timetable. */
  const editDraft = (draft: FlowDraft) => {
    const text = JSON.stringify(draft.definition, null, 2);
    setDescribing(false);
    // `was` differs, so leaving asks first: the draft would be lost.
    setEditing({ token: ++editorSeq.current, id: null, text, was: '', error: '', busy: false, discarding: false, schedule: draft.schedule });
  };

  const save = async () => {
    if (!editing || editing.busy) return;
    const { token, id, text } = editing;
    let definition: unknown;
    try {
      definition = JSON.parse(text);
    } catch {
      patchEditor(token, { error: t('agents.flows.edit.notJson') });
      return;
    }
    patchEditor(token, { busy: true, error: '', discarding: false });
    try {
      // What was typed is checked and, if it sends anything, shown before it can be saved.
      const review = editing.review ?? await reviewFlow(definition, id ? undefined : editing.schedule, id);
      if (!editing.review && review.outbound.length > 0) {
        patchEditor(token, { busy: false, review });
        return;
      }
      if (id) await saveFlow(id, review);
      else await createFlow(review);
      setEditing((open) => (open?.token === token ? null : open));
      reload();
    } catch (err) {
      // A refused save starts over from the text.
      patchEditor(token, { busy: false, error: message(err), review: undefined });
    }
  };

  // Every way out of the editor comes through here: typed text is not dropped without a question.
  const closeEditor = () => {
    if (!editing || editing.busy) return;
    if (editing.text === editing.was) setEditing(null);
    else patchEditor(editing.token, { discarding: true });
  };

  const remove = async (flow: Flow) => {
    setDeleting(null);
    try {
      await deleteFlow(flow.id);
      if (selected === flow.id) setSelected(null);
      showRun(null);
      setNotice({ tone: 'info', text: t('agents.flows.delete.done', { name: flow.name }) });
    } catch (err) {
      setNotice({ tone: 'error', text: message(err) });
    }
    reload();
  };

  // Read from the newest list, so the dialog shows the next run after a save.
  const timed = (flows ?? []).find((f) => f.id === timing);
  const names = new Map((flows ?? []).map((f) => [f.id, f.name]));
  const denied = loadError && (loadError.status === 401 || loadError.status === 403);

  return (
    <Column width="page" className="flex flex-col gap-6 py-10"><div className="flex flex-col gap-6" data-flows-surface>
      <header className="flex flex-wrap items-end gap-x-4 gap-y-3">
        <div className="min-w-0 flex-1 basis-60">
          <h1 className="display h1">{t('agents.workflows.title')}</h1>
          <p className="lede">{t('agents.flows.subtitle')}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="ghost" onClick={reload} data-flows-refresh>
            <RefreshCw aria-hidden="true" /> <span className="max-sm:sr-only">{t('agents.workflows.refresh')}</span>
          </Button>
          <Button variant="ghost" disabled={!flows} onClick={() => setStarters(true)} data-flows-starters-open>
            <LayoutTemplate aria-hidden="true" /> {t('agents.flows.starter.open')}
          </Button>
          <Button variant="secondary" disabled={!flows} onClick={() => { setNotice(null); setDescribing(true); }} data-flows-new>
            <Plus aria-hidden="true" /> {t('agents.flows.new')}
          </Button>
        </div>
      </header>

      {notice && (
        <div role={notice.tone === 'error' ? 'alert' : 'status'} className={cn('banner', notice.tone === 'error' && 'err')} style={{ marginBottom: 0 }} data-flows-notice>
          <span>{notice.text}</span>
        </div>
      )}

      {loadError && (
        <div role="alert" className={cn('feed-card', denied && 'warn')} data-flows-error={loadError.status}>
          <div className="flex items-center gap-2 font-medium text-fg">
            <AlertCircle className="i" aria-hidden="true" />
            <span>
              {loadError.status === 401 ? t('agents.workflows.unauth.title')
                : loadError.status === 403 ? t('agents.workflows.forbidden.title')
                  : t('agents.workflows.error.title')}
            </span>
          </div>
          <p className="text-sm text-fg-muted">
            {loadError.status === 401 ? t('agents.workflows.unauth.body')
              : loadError.status === 403 ? t('agents.workflows.forbidden.body')
                : loadError.text}
          </p>
          {!denied && <div><Button variant="secondary" size="sm" onClick={reload}>{t('agents.workflows.retry')}</Button></div>}
        </div>
      )}

      {!flows && !loadError && <p className="feed-card text-sm text-fg-subtle" role="status">{t('agents.workflows.loading')}</p>}

      {flows && !denied && (
        <>
          <section aria-labelledby="flows-list-heading">
            <div className="sec-label" style={{ marginTop: 0 }}>
              <h2 id="flows-list-heading"><b>{t('agents.workflows.list.heading')}</b></h2>
            </div>
            {flows.length === 0 ? (
              <div className="feed-card" data-flows-empty>
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <p className="text-sm text-fg-subtle">{t('agents.flows.empty')}</p>
                  <Button size="sm" variant="secondary" onClick={() => setStarters(true)} data-flows-empty-starters>
                    <LayoutTemplate aria-hidden="true" /> {t('agents.flows.starter.title')}
                  </Button>
                </div>
              </div>
            ) : (
              <ul className="list" data-flows-list>
                {flows.map((flow) => {
                  const last = flow.lastRun;
                  const running = Boolean(last && going(last.state));
                  return (
                    <li key={flow.id} data-flow-row={flow.id} className={cn(selected === flow.id && 'bg-selected')}>
                      <div className="lrow flex-wrap">
                        <div className="min-w-0 flex-1 basis-56">
                          <button
                            type="button"
                            aria-pressed={selected === flow.id}
                            onClick={() => { showRun(null); setSelected(selected === flow.id ? null : flow.id); }}
                            className="t min-w-0 truncate text-left font-medium hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
                            data-flow-select={flow.id}
                          >
                            {flow.name}
                          </button>
                          {flow.description && <p className="m">{flow.description}</p>}
                          <p className="m">
                            {tPlural('agents.flows.steps', flow.steps.length)}
                            {' · '}
                            {last
                              ? t('agents.flows.lastRun', { state: STATE_LABEL[last.state](), when: formatDateTime(last.createdAt) })
                              : t('agents.flows.neverRun')}
                          </p>
                          {automatic(flow) && <p className="m" data-flow-auto={flow.id}>{automatic(flow)}</p>}
                        </div>
                        <div className="flex flex-wrap items-center gap-2">
                          {(flow.schedule || flow.hasHook) && (
                            <Switch checked={flow.enabled} aria-label={t('agents.flows.auto.aria', { name: flow.name })} onCheckedChange={(on) => void allow(flow, on)} data-flow-enabled={flow.id} />
                          )}
                          <Button
                            size="sm"
                            variant="secondary"
                            disabled={running || starting === flow.id}
                            onClick={() => flow.inputs.length
                              ? setAsking({ flow, values: Object.fromEntries(flow.inputs.map((i) => [i.name, i.default ?? ''])) })
                              : void start(flow, {})}
                            data-flow-run={flow.id}
                          >
                            <Play aria-hidden="true" /> {running ? t('agents.flows.state.running') : t('agents.workflows.action.run')}
                          </Button>
                          <Button size="icon-sm" variant="ghost" aria-label={t('agents.flows.when.title', { name: flow.name })} title={t('agents.flows.when.title', { name: flow.name })} onClick={() => setTiming(flow.id)} data-flow-timing={flow.id}>
                            <CalendarClock aria-hidden="true" />
                          </Button>
                          <Button size="icon-sm" variant="ghost" aria-label={t('agents.flows.edit.aria', { name: flow.name })} title={t('agents.flows.edit.aria', { name: flow.name })} onClick={() => void edit(flow)} data-flow-edit={flow.id}>
                            <Pencil aria-hidden="true" />
                          </Button>
                          <Button size="icon-sm" variant="ghost" aria-label={t('agents.flows.delete.aria', { name: flow.name })} title={t('agents.flows.delete.aria', { name: flow.name })} onClick={() => setDeleting(flow)} data-flow-delete={flow.id}>
                            <Trash2 aria-hidden="true" />
                          </Button>
                        </div>
                      </div>
                      {asking?.flow.id === flow.id && (
                        <form
                          className="flex flex-col gap-3 px-4 pb-4"
                          onSubmit={(e) => { e.preventDefault(); void start(flow, asking.values); }}
                          data-flow-inputs={flow.id}
                        >
                          {flow.inputs.map((input) => (
                            <label key={input.name} className="flex flex-col gap-1 text-sm">
                              <span className="text-fg-muted">{input.label || input.name}</span>
                              <Input
                                value={asking.values[input.name] ?? ''}
                                onChange={(e) => setAsking({ flow, values: { ...asking.values, [input.name]: e.target.value } })}
                              />
                            </label>
                          ))}
                          <div className="flex gap-2">
                            <Button type="submit" size="sm" disabled={starting === flow.id}>{t('agents.flows.start')}</Button>
                            <Button type="button" size="sm" variant="ghost" onClick={() => setAsking(null)}>{t('agents.flows.cancel')}</Button>
                          </div>
                        </form>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          <section aria-labelledby="flows-runs-heading">
            <div className="sec-label" style={{ marginTop: 0 }}>
              <h2 id="flows-runs-heading"><b>{t('agents.flows.runs.heading')}</b></h2>
              {selected && (
                <Button variant="ghost" size="sm" className="ml-auto" onClick={() => { showRun(null); setSelected(null); }}>
                  {t('agents.workflows.executions.showAll')}
                </Button>
              )}
            </div>
            {runs.length === 0 ? (
              <p className="feed-card text-sm text-fg-subtle" data-flows-runs-empty>{t('agents.flows.runs.empty')}</p>
            ) : (
              <ul className="list" data-flows-runs>
                {runs.map((run) => {
                  const open = openRun === run.id;
                  return (
                    <li key={run.id} data-flow-run-row={run.id}>
                      <div className="lrow">
                        <StateIcon state={run.state} />
                        <button type="button" aria-expanded={open} onClick={() => showRun(open ? null : run.id)} className="min-w-0 flex-1 text-left" data-flow-run-open={run.id}>
                          <span className="t block truncate">{names.get(run.workflowId) ?? run.workflowId}</span>
                          <span className="m block">
                            <span data-run-state={run.state} className="font-medium">{STATE_LABEL[run.state]()}</span>
                            {' · '}
                            {formatDateTime(run.createdAt)}
                            {' · '}
                            {TRIGGER_LABEL[run.trigger]?.() ?? run.trigger}
                          </span>
                          {run.error && <span className="m block text-danger">{run.error}</span>}
                        </button>
                        {going(run.state) && (
                          <Button size="sm" variant="ghost" disabled={stopping.has(run.id)} onClick={() => setConfirmStop(run)} data-flow-run-stop={run.id}>{t('agents.flows.stop')}</Button>
                        )}
                      </div>
                      {open && (
                        <ol className="flex flex-col gap-3 px-4 pb-4" data-flow-steps={run.id}>
                          {steps.map((step) => (
                            <li key={step.stepId} className="flex gap-3" data-flow-step={step.stepId}>
                              <StateIcon state={step.state} />
                              <div className="min-w-0 flex-1">
                                <div className="text-sm break-words">
                                  <span className="font-medium">{step.name}</span>
                                  <span className="text-fg-subtle">
                                    {' · '}
                                    {STATE_LABEL[step.state]()}
                                    {step.attempts > 1 && ` · ${tPlural('agents.flows.attempts', step.attempts)}`}
                                  </span>
                                </div>
                                {step.error && <p className="text-sm break-words text-danger">{step.error}</p>}
                                {step.output && <pre className="mt-1 max-h-60 overflow-auto whitespace-pre-wrap break-words rounded-md bg-field p-2 text-xs">{step.output}</pre>}
                              </div>
                            </li>
                          ))}
                        </ol>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        </>
      )}

      {timed && <FlowTriggers key={timed.id} flow={timed} onClose={() => setTiming(null)} onChanged={reload} />}
      {starters && (
        <FlowStarters
          existing={(flows ?? []).map((flow) => flow.name)}
          onClose={() => setStarters(false)}
          onAdded={(name, cron) => {
            setStarters(false);
            setNotice({
              tone: 'info',
              text: cron
                ? t('agents.flows.starter.addedScheduled', { name, when: describeCron(cron) })
                : t('agents.flows.starter.added', { name }),
            });
            reload();
          }}
        />
      )}

      {describing && (
        <FlowDraftDialog
          onClose={() => setDescribing(false)}
          onWrite={() => { setDescribing(false); void edit(null); }}
          onEdit={editDraft}
          onSaved={(name) => {
            setDescribing(false);
            setNotice({ tone: 'info', text: t('agents.flows.review.saved', { name }) });
            reload();
          }}
        />
      )}

      <Dialog open={editing !== null} onOpenChange={(open) => { if (!open) closeEditor(); }}>
        <DialogContent data-flows-editor>
          <DialogHeader>
            <DialogTitle>{editing?.review ? t('agents.flows.review.title') : editing?.id ? t('agents.flows.edit.title') : t('agents.flows.new')}</DialogTitle>
            <DialogDescription>{editing?.review ? t('agents.flows.review.hint') : t('agents.flows.edit.hint')}</DialogDescription>
          </DialogHeader>
          {editing?.review ? (
            <>
              <p className="font-medium break-words" data-flows-editor-name>{editing.review.definition.name}</p>
              <Leaves outbound={editing.review.outbound} readable={namer(editing.review.definition)} />
            </>
          ) : (
            <Textarea
              rows={16}
              spellCheck={false}
              className="max-h-96 min-h-48 shrink-0 overflow-auto rounded-md bg-field p-3 font-mono text-xs focus-visible:ring-2 focus-visible:ring-brand"
              aria-label={t('agents.flows.edit.label')}
              value={editing?.text ?? ''}
              readOnly={editing?.busy}
              onChange={(e) => editing && patchEditor(editing.token, { text: e.target.value, discarding: false })}
            />
          )}
          {editing?.schedule && (
            <p className="text-sm text-fg-muted" data-flows-editor-timetable>
              {t('agents.flows.review.editorTimetable', { when: describeCron(editing.schedule.cron) })}
            </p>
          )}
          {editing?.error && <p role="alert" className="text-sm text-danger" data-flows-editor-error>{editing.error}</p>}
          {editing?.discarding ? (
            <DialogFooter className="flex-wrap items-center">
              <p role="alert" className="mr-auto text-sm">{t('agents.flows.discard.ask')}</p>
              <Button variant="ghost" onClick={() => setEditing(null)} data-flows-discard>{t('agents.flows.discard.confirm')}</Button>
              <Button onClick={() => patchEditor(editing.token, { discarding: false })} data-flows-keep>{t('agents.flows.discard.keep')}</Button>
            </DialogFooter>
          ) : (
            <DialogFooter className={editing?.review ? FOOTER : undefined}>
              {editing?.review && (
                <Button variant="ghost" className="mr-auto" disabled={editing.busy} onClick={() => patchEditor(editing.token, { review: undefined })} data-flows-review-back>{t('agents.flows.back')}</Button>
              )}
              <Button variant="ghost" disabled={editing?.busy} onClick={closeEditor} data-flows-cancel>{t('agents.flows.cancel')}</Button>
              <Button disabled={editing?.busy} onClick={() => void save()} data-flows-save>{t('agents.flows.save')}</Button>
            </DialogFooter>
          )}
        </DialogContent>
      </Dialog>

      <AlertDialog open={deleting !== null} onOpenChange={(open) => { if (!open) setDeleting(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('agents.flows.delete.title', { name: deleting?.name ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>
              {t('agents.flows.delete.body')}
              {deleting?.lastRun && going(deleting.lastRun.state) && ` ${t('agents.flows.delete.running')}`}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('agents.flows.cancel')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => deleting && void remove(deleting)} data-flows-delete-confirm>{t('agents.flows.delete.confirm')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={confirmStop !== null} onOpenChange={(open) => { if (!open) setConfirmStop(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('agents.flows.stopAsk.title')}</AlertDialogTitle>
            <AlertDialogDescription>{t('agents.flows.stopAsk.body', { name: names.get(confirmStop?.workflowId ?? '') ?? '' })}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('agents.flows.stopAsk.keep')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => confirmStop && void stop(confirmStop)} data-flows-stop-confirm>{t('agents.flows.stop')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div></Column>
  );
}

/** `#/workflows` with the switch on. */
export function NativeWorkflowsPage() {
  return (
    <SurfaceLayout title={t('agents.workflows.title')} ownHeading>
      <NativeWorkflowsSurface />
    </SurfaceLayout>
  );
}
