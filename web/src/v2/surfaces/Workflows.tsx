import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  AlertCircle,
  CheckCircle2,
  Clock,
  ExternalLink,
  Play,
  RefreshCw,
  ShieldAlert,
  Workflow,
  XCircle,
} from 'lucide-react';
import { Button } from '../components/ui/button';
import { Column } from '../shell/SurfaceLayout';
import { cn } from '../lib/utils';
import { t } from '../i18n';
import '../i18n/agents';
import {
  WorkflowsApiError,
  fetchWorkflowExecutions,
  fetchWorkflows,
  runWorkflow,
  setWorkflowActive,
  type WorkflowExecution,
  type WorkflowItem,
} from '../data/workflows-api';

type LoadState = 'loading' | 'ready' | 'unauth' | 'forbidden' | 'unconfigured' | 'key_missing' | 'error';

function formatStamp(iso: string | null): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toISOString().slice(0, 16).replace('T', ' ');
}

function executionStatusTone(status: string): string {
  const s = status.toLowerCase();
  if (s === 'success') return 'text-success';
  if (s === 'error' || s === 'crashed' || s === 'failed') return 'text-danger';
  if (s === 'running' || s === 'waiting' || s === 'new') return 'text-warning';
  return 'text-fg-subtle';
}

function ExecutionStatusIcon({ status }: { status: string }) {
  const s = status.toLowerCase();
  if (s === 'success') return <CheckCircle2 className="size-4 shrink-0 text-success" aria-hidden="true" />;
  if (s === 'error' || s === 'crashed' || s === 'failed') {
    return <XCircle className="size-4 shrink-0 text-danger" aria-hidden="true" />;
  }
  return <Clock className="size-4 shrink-0 text-warning" aria-hidden="true" />;
}

/** Native Workflows surface backed by /api/workflows/* with explicit n8n authoring hand-off. */
export function WorkflowsSurface() {
  const [state, setState] = useState<LoadState>('loading');
  const [errorMsg, setErrorMsg] = useState<string>('');
  const [workflows, setWorkflows] = useState<WorkflowItem[]>([]);
  const [executions, setExecutions] = useState<WorkflowExecution[]>([]);
  const [editorUrl, setEditorUrl] = useState<string>('/app/n8n/');
  const [selectedWfId, setSelectedWfId] = useState<string | null>(null);
  const [busyToggle, setBusyToggle] = useState<Record<string, boolean>>({});
  const [busyRun, setBusyRun] = useState<Record<string, boolean>>({});
  const [actionNotice, setActionNotice] = useState<{
    tone: 'info' | 'error';
    text: string;
    editorHref?: string;
  } | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  const load = useCallback(async (filterId?: string | null) => {
    setRefreshing(true);
    try {
      const [wfRes, execRes] = await Promise.all([
        fetchWorkflows(),
        fetchWorkflowExecutions(filterId ?? undefined, 25),
      ]);
      setWorkflows(wfRes.workflows);
      setEditorUrl(wfRes.editorUrl);
      setExecutions(execRes);
      setErrorMsg('');
      setState('ready');
    } catch (err) {
      if (err instanceof WorkflowsApiError) {
        if (err.status === 401) {
          setState('unauth');
        } else if (err.status === 403) {
          setState('forbidden');
        } else if (err.status === 404) {
          setState('unconfigured');
        } else if (err.status === 503 && err.code === 'N8N_KEY_MISSING') {
          if (err.editorUrl) setEditorUrl(err.editorUrl);
          setState('key_missing');
        } else {
          setErrorMsg(err.message);
          setState('error');
        }
      } else {
        setErrorMsg(err instanceof Error ? err.message : t('agents.workflows.error.generic'));
        setState('error');
      }
    } finally {
      setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void load(selectedWfId);
  }, [load, selectedWfId]);

  const wfNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const w of workflows) map.set(w.id, w.name);
    return map;
  }, [workflows]);

  const handleToggle = async (wf: WorkflowItem) => {
    const nextActive = !wf.active;
    setBusyToggle((prev) => ({ ...prev, [wf.id]: true }));
    setActionNotice(null);
    try {
      const updated = await setWorkflowActive(wf.id, nextActive);
      setWorkflows((prev) =>
        prev.map((item) =>
          item.id === wf.id
            ? {
                ...item,
                active: updated.active,
                canRun: updated.active ? item.canRun : false,
                updatedAt: updated.updatedAt ?? item.updatedAt,
              }
            : item,
        ),
      );
      setActionNotice({
        tone: 'info',
        text: updated.active
          ? t('agents.workflows.notice.activated', { name: wf.name })
          : t('agents.workflows.notice.deactivated', { name: wf.name }),
      });
      await load(selectedWfId);
    } catch (err) {
      setActionNotice({
        tone: 'error',
        text: err instanceof Error ? err.message : t('agents.workflows.error.toggle'),
      });
    } finally {
      setBusyToggle((prev) => ({ ...prev, [wf.id]: false }));
    }
  };

  const handleRun = async (wf: WorkflowItem) => {
    setBusyRun((prev) => ({ ...prev, [wf.id]: true }));
    setActionNotice(null);
    try {
      const res = await runWorkflow(wf.id);
      setActionNotice({
        tone: 'info',
        text: res.executionId
          ? t('agents.workflows.notice.startedId', { name: wf.name, id: res.executionId })
          : t('agents.workflows.notice.started', { name: wf.name }),
      });
      await load(selectedWfId);
    } catch (err) {
      if (err instanceof WorkflowsApiError && (err.status === 501 || err.code === 'RUN_UNAVAILABLE')) {
        setActionNotice({
          tone: 'error',
          text: err.message,
          editorHref: err.editorUrl || editorUrl,
        });
      } else if (err instanceof WorkflowsApiError && (err.status === 409 || err.code === 'WORKFLOW_INACTIVE')) {
        setActionNotice({
          tone: 'error',
          text: t('agents.workflows.error.inactive'),
        });
      } else {
        setActionNotice({
          tone: 'error',
          text: err instanceof Error ? err.message : t('agents.workflows.error.run'),
        });
      }
    } finally {
      setBusyRun((prev) => ({ ...prev, [wf.id]: false }));
    }
  };

  return (
    <Column width="composer" className="py-6"><div className="flex flex-col gap-5" data-workflows-surface>
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <Workflow className="size-5 shrink-0 text-fg-muted" aria-hidden="true" />
            <h1 className="font-display text-display leading-none">{t('agents.workflows.title')}</h1>
          </div>
          <p className="mt-1.5 text-sm text-fg-subtle">{t('agents.workflows.subtitle')}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="ghost"
            className="min-h-11 gap-1.5 px-3"
            onClick={() => void load(selectedWfId)}
            disabled={refreshing}
            data-workflows-refresh
          >
            <RefreshCw className={cn('size-4', refreshing && 'animate-spin')} aria-hidden="true" />
            <span>{t('agents.workflows.refresh')}</span>
          </Button>
          {state === 'ready' && (
            <a
              href={editorUrl}
              target="_blank"
              rel="noopener noreferrer"
              data-workflows-editor-link
              className="inline-flex min-h-11 items-center gap-1.5 rounded-md bg-bg-subtle px-3 text-sm font-medium text-fg transition-colors hover:bg-selected focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            >
              <span>{t('agents.workflows.openEditor')}</span>
              <ExternalLink className="size-4 shrink-0" aria-hidden="true" />
            </a>
          )}
        </div>
      </header>

      {actionNotice && (
        <div
          role={actionNotice.tone === 'error' ? 'alert' : 'status'}
          aria-live="polite"
          data-workflows-notice
          className={cn(
            'flex flex-wrap items-center justify-between gap-2 rounded-lg bg-bg-subtle px-3.5 py-2.5 text-sm',
            actionNotice.tone === 'error' ? 'text-danger' : 'text-fg',
          )}
        >
          <span>{actionNotice.text}</span>
          {actionNotice.editorHref && (
            <a
              href={actionNotice.editorHref}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex min-h-11 items-center gap-1 font-medium text-fg underline"
            >
              <span>{t('agents.workflows.action.openToRun')}</span>
              <ExternalLink className="size-3.5 shrink-0" aria-hidden="true" />
            </a>
          )}
        </div>
      )}

      {state === 'loading' && (
        <div className="rounded-xl bg-bg-subtle p-6 text-sm text-fg-subtle" data-workflows-loading>
          {t('agents.workflows.loading')}
        </div>
      )}

      {state === 'unauth' && (
        <div role="alert" className="flex flex-col gap-2 rounded-xl bg-bg-subtle p-6" data-workflows-unauth>
          <div className="flex items-center gap-2 font-medium text-fg">
            <ShieldAlert className="size-5 shrink-0 text-warning" aria-hidden="true" />
            <span>{t('agents.workflows.unauth.title')}</span>
          </div>
          <p className="text-sm text-fg-subtle">{t('agents.workflows.unauth.body')}</p>
        </div>
      )}

      {state === 'forbidden' && (
        <div role="alert" className="flex flex-col gap-2 rounded-xl bg-bg-subtle p-6" data-workflows-forbidden>
          <div className="flex items-center gap-2 font-medium text-fg">
            <ShieldAlert className="size-5 shrink-0 text-warning" aria-hidden="true" />
            <span>{t('agents.workflows.forbidden.title')}</span>
          </div>
          <p className="text-sm text-fg-subtle">{t('agents.workflows.forbidden.body')}</p>
        </div>
      )}

      {state === 'unconfigured' && (
        <div className="flex flex-col gap-2 rounded-xl bg-bg-subtle p-6" data-workflows-unconfigured>
          <div className="flex items-center gap-2 font-medium text-fg">
            <Workflow className="size-5 shrink-0 text-fg-muted" aria-hidden="true" />
            <span>{t('agents.workflows.unconfigured.title')}</span>
          </div>
          <p className="text-sm text-fg-subtle">{t('agents.workflows.unconfigured.body')}</p>
        </div>
      )}

      {state === 'key_missing' && (
        <div className="flex flex-col gap-3 rounded-xl bg-bg-subtle p-6" data-workflows-key-missing>
          <div className="flex items-center gap-2 font-medium text-fg">
            <Workflow className="size-5 shrink-0 text-fg-muted" aria-hidden="true" />
            <span>{t('agents.workflows.keyMissing.title')}</span>
          </div>
          <p className="text-sm text-fg-subtle">{t('agents.workflows.keyMissing.steps')}</p>
          <p className="text-xs text-fg-subtle">{t('agents.workflows.keyMissing.note')}</p>
          <div>
            <a
              href={editorUrl}
              target="_blank"
              rel="noopener noreferrer"
              data-workflows-setup-open
              className="inline-flex min-h-11 items-center gap-1.5 rounded-md bg-surface px-4 text-sm font-medium text-fg transition-colors hover:bg-selected focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            >
              <span>{t('agents.workflows.keyMissing.open')}</span>
              <ExternalLink className="size-4 shrink-0" aria-hidden="true" />
            </a>
          </div>
        </div>
      )}

      {state === 'error' && (
        <div role="alert" className="flex flex-col gap-3 rounded-xl bg-bg-subtle p-6" data-workflows-error>
          <div className="flex items-center gap-2 font-medium text-danger">
            <AlertCircle className="size-5 shrink-0" aria-hidden="true" />
            <span>{t('agents.workflows.error.title')}</span>
          </div>
          <p className="text-sm text-fg-subtle">{errorMsg || t('agents.workflows.error.generic')}</p>
          <div>
            <Button
              variant="secondary"
              className="min-h-11 px-4"
              onClick={() => void load(selectedWfId)}
              data-workflows-retry
            >
              {t('agents.workflows.retry')}
            </Button>
          </div>
        </div>
      )}

      {state === 'ready' && (
        <>
          <section aria-labelledby="workflows-list-heading" className="flex flex-col gap-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 id="workflows-list-heading" className="text-sm font-medium text-fg-muted">
                {t('agents.workflows.list.heading')}
              </h2>
              <span className="text-xs text-fg-subtle">{t('agents.workflows.authoringNote')}</span>
            </div>

            {workflows.length === 0 ? (
              <div className="rounded-xl bg-bg-subtle p-6 text-sm text-fg-subtle" data-workflows-empty>
                {t('agents.workflows.empty')}
              </div>
            ) : (
              <ul className="flex flex-col gap-2.5" data-workflows-list>
                {workflows.map((wf) => {
                  const toggling = Boolean(busyToggle[wf.id]);
                  const running = Boolean(busyRun[wf.id]);
                  const isSelected = selectedWfId === wf.id;
                  return (
                    <li
                      key={wf.id}
                      data-workflow-row={wf.id}
                      className={cn(
                        'flex flex-col gap-3 rounded-xl bg-bg-subtle p-4 transition-colors sm:flex-row sm:items-center sm:justify-between',
                        isSelected && 'bg-selected',
                      )}
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <button
                            type="button"
                            onClick={() => setSelectedWfId(isSelected ? null : wf.id)}
                            className="min-h-11 truncate text-left font-medium text-fg hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
                            data-workflow-select={wf.id}
                          >
                            {wf.name || wf.id}
                          </button>
                          <span
                            data-workflow-state={wf.active ? 'active' : 'inactive'}
                            className={cn(
                              'inline-flex items-center rounded-full px-2 py-0.5 text-xs font-medium',
                              wf.active ? 'bg-surface text-success' : 'bg-surface text-fg-subtle',
                            )}
                          >
                            {wf.active ? t('agents.workflows.state.active') : t('agents.workflows.state.inactive')}
                          </span>
                        </div>
                        <p className="mt-0.5 text-xs text-fg-subtle">
                          {t('agents.workflows.meta', {
                            nodes: wf.nodesCount,
                            updated: formatStamp(wf.updatedAt),
                          })}
                        </p>
                      </div>

                      <div className="flex flex-wrap items-center gap-2">
                        <Button
                          variant="ghost"
                          role="switch"
                          aria-checked={wf.active}
                          aria-label={t('agents.workflows.toggle.aria', { name: wf.name || wf.id })}
                          disabled={toggling}
                          onClick={() => void handleToggle(wf)}
                          className="min-h-11 px-3"
                          data-workflow-toggle={wf.id}
                        >
                          {wf.active ? t('agents.workflows.action.deactivate') : t('agents.workflows.action.activate')}
                        </Button>
                        {wf.canRun ? (
                          <Button
                            variant="secondary"
                            disabled={running}
                            onClick={() => void handleRun(wf)}
                            className="min-h-11 gap-1.5 px-3"
                            data-workflow-run={wf.id}
                          >
                            <Play className="size-3.5 shrink-0" aria-hidden="true" />
                            <span>{running ? t('agents.workflows.action.running') : t('agents.workflows.action.run')}</span>
                          </Button>
                        ) : (
                          <a
                            href={editorUrl}
                            target="_blank"
                            rel="noopener noreferrer"
                            data-workflow-open-n8n={wf.id}
                            className="inline-flex min-h-11 items-center gap-1.5 rounded-md bg-surface px-3 text-xs font-medium text-fg-muted transition-colors hover:bg-selected hover:text-fg focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
                          >
                            <span>{t('agents.workflows.action.openToRun')}</span>
                            <ExternalLink className="size-3.5 shrink-0" aria-hidden="true" />
                          </a>
                        )}
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          <section aria-labelledby="workflows-exec-heading" className="flex flex-col gap-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 id="workflows-exec-heading" className="text-sm font-medium text-fg-muted">
                {t('agents.workflows.executions.heading')}
              </h2>
              {selectedWfId && (
                <Button
                  variant="ghost"
                  className="min-h-11 px-3 text-xs"
                  onClick={() => setSelectedWfId(null)}
                  data-workflows-clear-filter
                >
                  {t('agents.workflows.executions.showAll')}
                </Button>
              )}
            </div>

            {executions.length === 0 ? (
              <div className="rounded-xl bg-bg-subtle p-5 text-sm text-fg-subtle" data-workflows-executions-empty>
                {t('agents.workflows.executions.empty')}
              </div>
            ) : (
              <ul className="flex flex-col gap-2" data-workflows-executions>
                {executions.map((ex) => (
                  <li
                    key={ex.id}
                    data-execution-row={ex.id}
                    className="flex flex-col gap-1.5 rounded-xl bg-bg-subtle p-3.5"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <ExecutionStatusIcon status={ex.status} />
                        <span className="truncate text-sm font-medium text-fg">
                          {wfNameById.get(ex.workflowId) || ex.workflowId}
                        </span>
                        <span
                          data-execution-status={ex.status}
                          className={cn('text-xs font-medium capitalize', executionStatusTone(ex.status))}
                        >
                          {ex.status}
                        </span>
                      </div>
                      <span className="text-xs text-fg-subtle">{formatStamp(ex.startedAt)}</span>
                    </div>
                    {ex.error && (
                      <p className="text-xs text-danger" data-execution-error={ex.id}>
                        {ex.error}
                      </p>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </section>
        </>
      )}
    </div></Column>
  );
}
