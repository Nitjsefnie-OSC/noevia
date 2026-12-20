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
  if (s === 'success') return <CheckCircle2 className="i text-success" aria-hidden="true" />;
  if (s === 'error' || s === 'crashed' || s === 'failed') {
    return <XCircle className="i text-danger" aria-hidden="true" />;
  }
  return <Clock className="i text-warning" aria-hidden="true" />;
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

  const openLink = 'btn';
  return (
    <Column width="page" className="flex flex-col gap-6 py-10"><div className="flex flex-col gap-6" data-workflows-surface>
      <header className="flex flex-wrap items-end gap-x-4 gap-y-3">
        <div className="min-w-0 flex-1 basis-60">
          <h1 className="display h1">{t('agents.workflows.title')}</h1>
          <p className="lede">{t('agents.workflows.subtitle')}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            className="btn ghost"
            onClick={() => void load(selectedWfId)}
            disabled={refreshing}
            data-workflows-refresh
          >
            <RefreshCw className={cn('i', refreshing && 'motion-safe:animate-spin')} strokeWidth={1.6} aria-hidden="true" />
            <span>{t('agents.workflows.refresh')}</span>
          </button>
          {state === 'ready' && (
            <a href={editorUrl} target="_blank" rel="noopener noreferrer" data-workflows-editor-link className={openLink}>
              <span>{t('agents.workflows.openEditor')}</span>
              <ExternalLink className="i" strokeWidth={1.6} aria-hidden="true" />
            </a>
          )}
        </div>
      </header>

      {actionNotice && (
        <div
          role={actionNotice.tone === 'error' ? 'alert' : 'status'}
          aria-live="polite"
          data-workflows-notice
          className={cn('banner', actionNotice.tone === 'error' && 'err')}
          style={{ marginBottom: 0 }}
        >
          <span>{actionNotice.text}</span>
          {actionNotice.editorHref && (
            <a href={actionNotice.editorHref} target="_blank" rel="noopener noreferrer" className="btn sm">
              <span>{t('agents.workflows.action.openToRun')}</span>
              <ExternalLink className="i" strokeWidth={1.6} aria-hidden="true" />
            </a>
          )}
        </div>
      )}

      {state === 'loading' && (
        <p className="feed-card text-sm text-fg-subtle" data-workflows-loading>
          {t('agents.workflows.loading')}
        </p>
      )}

      {state === 'unauth' && (
        <div role="alert" className="feed-card warn" data-workflows-unauth>
          <div className="flex items-center gap-2 font-medium text-fg">
            <ShieldAlert className="i text-warning" strokeWidth={1.6} aria-hidden="true" />
            <span>{t('agents.workflows.unauth.title')}</span>
          </div>
          <p className="text-sm text-fg-muted">{t('agents.workflows.unauth.body')}</p>
        </div>
      )}

      {state === 'forbidden' && (
        <div role="alert" className="feed-card warn" data-workflows-forbidden>
          <div className="flex items-center gap-2 font-medium text-fg">
            <ShieldAlert className="i text-warning" strokeWidth={1.6} aria-hidden="true" />
            <span>{t('agents.workflows.forbidden.title')}</span>
          </div>
          <p className="text-sm text-fg-muted">{t('agents.workflows.forbidden.body')}</p>
        </div>
      )}

      {state === 'unconfigured' && (
        <div className="feed-card" data-workflows-unconfigured>
          <div className="flex items-center gap-2 font-medium text-fg">
            <Workflow className="i text-fg-muted" strokeWidth={1.6} aria-hidden="true" />
            <span>{t('agents.workflows.unconfigured.title')}</span>
          </div>
          <p className="text-sm text-fg-muted">{t('agents.workflows.unconfigured.body')}</p>
        </div>
      )}

      {state === 'key_missing' && (
        <div className="feed-card" data-workflows-key-missing>
          <div className="flex items-center gap-2 font-medium text-fg">
            <Workflow className="i text-fg-muted" strokeWidth={1.6} aria-hidden="true" />
            <span>{t('agents.workflows.keyMissing.title')}</span>
          </div>
          <p className="text-sm text-fg-muted">{t('agents.workflows.keyMissing.steps')}</p>
          <p className="text-xs text-fg-subtle">{t('agents.workflows.keyMissing.note')}</p>
          <div>
            <a href={editorUrl} target="_blank" rel="noopener noreferrer" data-workflows-setup-open className="btn ink">
              <span>{t('agents.workflows.keyMissing.open')}</span>
              <ExternalLink className="i" strokeWidth={1.6} aria-hidden="true" />
            </a>
          </div>
        </div>
      )}

      {state === 'error' && (
        <div role="alert" className="feed-card" data-workflows-error>
          <div className="flex items-center gap-2 font-medium text-danger">
            <AlertCircle className="i" strokeWidth={1.6} aria-hidden="true" />
            <span>{t('agents.workflows.error.title')}</span>
          </div>
          <p className="text-sm text-fg-muted">{errorMsg || t('agents.workflows.error.generic')}</p>
          <div>
            <button type="button" className="btn" onClick={() => void load(selectedWfId)} data-workflows-retry>
              {t('agents.workflows.retry')}
            </button>
          </div>
        </div>
      )}

      {state === 'ready' && (
        <>
          <section aria-labelledby="workflows-list-heading">
            <div className="sec-label" style={{ marginTop: 0 }}>
              <h2 id="workflows-list-heading"><b>{t('agents.workflows.list.heading')}</b></h2>
              <span className="ml-auto text-right">{t('agents.workflows.authoringNote')}</span>
            </div>

            {workflows.length === 0 ? (
              <p className="feed-card text-sm text-fg-subtle" data-workflows-empty>
                {t('agents.workflows.empty')}
              </p>
            ) : (
              <ul className="list" data-workflows-list>
                {workflows.map((wf) => {
                  const toggling = Boolean(busyToggle[wf.id]);
                  const running = Boolean(busyRun[wf.id]);
                  const isSelected = selectedWfId === wf.id;
                  return (
                    <li
                      key={wf.id}
                      data-workflow-row={wf.id}
                      className={cn('lrow flex-wrap transition-colors', isSelected && 'bg-selected')}
                    >
                      <div className="min-w-0 flex-1 basis-56">
                        <div className="flex flex-wrap items-center gap-2">
                          <button
                            type="button"
                            onClick={() => setSelectedWfId(isSelected ? null : wf.id)}
                            aria-pressed={isSelected}
                            className="t min-w-0 truncate text-left font-medium hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
                            data-workflow-select={wf.id}
                          >
                            {wf.name || wf.id}
                          </button>
                          <span
                            data-workflow-state={wf.active ? 'active' : 'inactive'}
                            className={cn('tag', wf.active && 'text-success')}
                          >
                            {wf.active ? t('agents.workflows.state.active') : t('agents.workflows.state.inactive')}
                          </span>
                        </div>
                        <p className="m">
                          {t('agents.workflows.meta', {
                            nodes: wf.nodesCount,
                            updated: formatStamp(wf.updatedAt),
                          })}
                        </p>
                      </div>

                      <div className="flex flex-wrap items-center gap-2">
                        <button
                          type="button"
                          role="switch"
                          aria-checked={wf.active}
                          aria-label={t('agents.workflows.toggle.aria', { name: wf.name || wf.id })}
                          disabled={toggling}
                          onClick={() => void handleToggle(wf)}
                          className="btn ghost sm"
                          data-workflow-toggle={wf.id}
                        >
                          {wf.active ? t('agents.workflows.action.deactivate') : t('agents.workflows.action.activate')}
                        </button>
                        {wf.canRun ? (
                          <button
                            type="button"
                            disabled={running}
                            onClick={() => void handleRun(wf)}
                            className="btn sm"
                            data-workflow-run={wf.id}
                          >
                            <Play className="i" strokeWidth={1.6} aria-hidden="true" />
                            <span>{running ? t('agents.workflows.action.running') : t('agents.workflows.action.run')}</span>
                          </button>
                        ) : (
                          <a
                            href={editorUrl}
                            target="_blank"
                            rel="noopener noreferrer"
                            data-workflow-open-n8n={wf.id}
                            className="btn sm"
                          >
                            <span>{t('agents.workflows.action.openToRun')}</span>
                            <ExternalLink className="i" strokeWidth={1.6} aria-hidden="true" />
                          </a>
                        )}
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          <section aria-labelledby="workflows-exec-heading">
            <div className="sec-label" style={{ marginTop: 0 }}>
              <h2 id="workflows-exec-heading"><b>{t('agents.workflows.executions.heading')}</b></h2>
              {selectedWfId && (
                <button type="button" className="btn ghost sm ml-auto" onClick={() => setSelectedWfId(null)} data-workflows-clear-filter>
                  {t('agents.workflows.executions.showAll')}
                </button>
              )}
            </div>

            {executions.length === 0 ? (
              <p className="feed-card text-sm text-fg-subtle" data-workflows-executions-empty>
                {t('agents.workflows.executions.empty')}
              </p>
            ) : (
              <ul className="list" data-workflows-executions>
                {executions.map((ex) => (
                  <li key={ex.id} data-execution-row={ex.id} className="lrow">
                    <ExecutionStatusIcon status={ex.status} />
                    <div className="min-w-0 flex-1">
                      <div className="t truncate">{wfNameById.get(ex.workflowId) || ex.workflowId}</div>
                      <div className="m">
                        <span
                          data-execution-status={ex.status}
                          className={cn('font-medium capitalize', executionStatusTone(ex.status))}
                        >
                          {ex.status}
                        </span>
                        {' · '}
                        {formatStamp(ex.startedAt)}
                      </div>
                      {ex.error && (
                        <p className="m text-danger" data-execution-error={ex.id}>
                          {ex.error}
                        </p>
                      )}
                    </div>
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
