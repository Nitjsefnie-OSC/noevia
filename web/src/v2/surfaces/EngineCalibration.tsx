import { useCallback, useEffect, useState } from 'react';
import {
  cancelCalibration, fetchCalibration, fetchModelEvidence, startCalibration,
  type CalibrationState, type ModelEvidence,
} from '../../shared/api';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import '../i18n/common';
import '../i18n/engine';
import { useT } from '../i18n';
import { formatDay } from '../i18n/format';

const JOB_STATUS = ['running', 'passed', 'failed', 'cancelled', 'interrupted'] as const;
const EVIDENCE_STATE = ['verified', 'failed', 'reported', 'stale', 'unverified', 'unavailable'] as const;
const EVIDENCE_CATEGORY = ['context_capacity', 'vision', 'mtp_acceptance', 'throughput'] as const;
const known = <T extends string>(list: readonly T[], v: unknown): v is T => typeof v === 'string' && (list as readonly string[]).includes(v);
const MIN_BUDGET = 15;
const MAX_BUDGET = 1800;

/** F7: Native calibration runner (GET/POST /api/models/calibration, POST /api/models/calibration/cancel) and measured model evidence (GET /api/models/evidence). */
export function EngineCalibration({ model }: { model: string }) {
  const t = useT();
  const statusText = (v: unknown) => (known(JOB_STATUS, v) ? t(`engine.cal.status.${v}`) : t('engine.cal.status.recorded'));
  const stateText = (v: unknown) => (known(EVIDENCE_STATE, v) ? t(`engine.cal.state.${v}`) : t('engine.cal.state.unavailable'));
  const categoryText = (v: string) => (known(EVIDENCE_CATEGORY, v) ? t(`engine.cal.cat.${v}`) : v);
  const [cal, setCal] = useState<CalibrationState | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [calError, setCalError] = useState<string | null>(null);
  const [evidence, setEvidence] = useState<ModelEvidence | null>(null);
  const [budgetText, setBudgetText] = useState('120');
  const [confirmPause, setConfirmPause] = useState(false);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  const loadCalibration = useCallback(async () => {
    try {
      const data = await fetchCalibration(model);
      setCal(data);
      setUnavailable(false);
      setCalError(null);
    } catch (e) {
      const raw = e instanceof Error ? e.message : String(e ?? '');
      const status = (e as { status?: number } | null)?.status;
      if (status === 404 || /404|unavailable/i.test(raw)) {
        setUnavailable(true);
        setCalError(null);
      } else {
        setCalError(plainError(e, t('engine.cal.loadFailed')));
      }
    }
  }, [model, t]);

  const loadEvidence = useCallback(async () => {
    if (!model) return;
    try {
      setEvidence(await fetchModelEvidence(model));
    } catch {
      setEvidence(null);
    }
  }, [model]);

  useEffect(() => {
    setCal(null);
    setUnavailable(false);
    setCalError(null);
    setEvidence(null);
    void loadCalibration();
    void loadEvidence();
  }, [loadCalibration, loadEvidence]);

  const running = cal?.job?.status === 'running';
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => { void loadCalibration(); }, 4000);
    return () => window.clearInterval(timer);
  }, [running, loadCalibration]);

  const budgetNum = Number(budgetText);
  const budgetValid = Number.isInteger(budgetNum) && budgetNum >= MIN_BUDGET && budgetNum <= MAX_BUDGET;

  const onStart = async () => {
    if (!confirmPause || !budgetValid || busy || running) return;
    setBusy(true);
    setActionError(null);
    try {
      const started = await startCalibration({ model, confirmPause: true, promptBudgetSeconds: budgetNum });
      setCal((prev) => ({ ...(prev ?? {}), job: started }));
      setConfirmPause(false);
    } catch (e) {
      setActionError(plainError(e, t('engine.cal.startFailed')));
    } finally {
      setBusy(false);
    }
  };

  const onCancel = async () => {
    if (busy || !running) return;
    setBusy(true);
    setActionError(null);
    try {
      const cancelled = await cancelCalibration();
      setCal((prev) => ({ ...(prev ?? {}), job: cancelled }));
      void loadEvidence();
    } catch (e) {
      setActionError(plainError(e, t('engine.cal.cancelFailed')));
    } finally {
      setBusy(false);
    }
  };

  const job = cal?.job ?? null;
  const history = cal?.history ?? [];

  return (
    <div className="flex flex-col gap-4" data-engine-calibration>
      <Card>
        <CardHeader>
          <CardTitle>{t('engine.cal.title')}</CardTitle>
          {job && (
            <Badge variant={job.status === 'passed' ? 'success' : job.status === 'failed' ? 'destructive' : 'outline'}>
              {statusText(job.status)}
            </Badge>
          )}
        </CardHeader>
        <p className="text-xs text-fg-subtle">{t('engine.cal.hint')}</p>
        {unavailable && <p className="text-sm text-fg-subtle" data-calibration-unavailable>{t('engine.cal.unavailable')}</p>}
        {calError && <p role="alert" className="text-sm text-danger">{calError}</p>}
        {actionError && <p role="alert" className="text-sm text-danger">{actionError}</p>}
        {!unavailable && job && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-md bg-field/60 px-3 py-2 text-xs text-fg-muted">
            <div className="min-w-0 flex-1">
              <span className="font-medium text-fg">{job.model}</span>
              {job.phase && <span className="ml-2 text-fg-subtle">{job.phase}</span>}
              {job.error && <p className="mt-1 text-danger">{job.error}</p>}
            </div>
            {running && (
              <Button variant="ghost" size="sm" data-calibration-cancel disabled={busy} onClick={() => void onCancel()}>
                {t('engine.cal.cancel')}
              </Button>
            )}
          </div>
        )}
        {!unavailable && !running && (
          <div className="flex flex-col gap-3 border-t border-border pt-3">
            <label className="flex max-w-xs flex-col gap-1 text-xs text-fg-muted">
              {t('engine.cal.budgetLabel')}
              <input
                type="number"
                min={MIN_BUDGET}
                max={MAX_BUDGET}
                step={1}
                value={budgetText}
                data-calibration-budget
                onChange={(e) => setBudgetText(e.target.value)}
                className="min-h-touch rounded-md bg-field px-2.5 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand tabular-nums"
              />
            </label>
            <label className="flex items-start gap-2 text-xs text-fg-muted">
              <input
                type="checkbox"
                checked={confirmPause}
                data-calibration-confirm
                onChange={(e) => setConfirmPause(e.target.checked)}
                className="mt-0.5 size-4 accent-brand"
              />
              <span>{t('engine.cal.confirmLabel')}</span>
            </label>
            <div>
              <Button size="sm" data-calibration-start disabled={busy || !confirmPause || !budgetValid} onClick={() => void onStart()}>
                {busy ? t('engine.cal.starting') : t('engine.cal.start')}
              </Button>
            </div>
          </div>
        )}
        {history.length > 0 && (
          <div className="flex flex-col gap-1.5 border-t border-border pt-3" data-calibration-history>
            <h3 className="text-xs font-medium text-fg-subtle">{t('engine.cal.historyTitle')}</h3>
            <ul className="flex flex-col gap-1 text-xs text-fg-muted">
              {history.slice(0, 5).map((entry, idx) => (
                <li key={idx} className="flex flex-wrap items-center justify-between gap-2 rounded-md bg-field/40 px-2.5 py-1.5 tabular-nums">
                  <span>{statusText(entry.status)}</span>
                  <span className="text-fg-subtle">{entry.at ? formatDay(new Date(entry.at)) : '—'}</span>
                </li>
              ))}
            </ul>
          </div>
        )}
      </Card>

      {evidence && (
        <Card data-model-evidence>
          <CardHeader>
            <CardTitle>{t('engine.cal.evidenceTitle')}</CardTitle>
            <Badge variant={evidence.tracked ? 'success' : 'outline'}>
              {evidence.tracked ? t('engine.cal.tracked') : t('engine.cal.untracked')}
            </Badge>
          </CardHeader>
          {evidence.categories.length === 0 ? (
            <p className="text-xs text-fg-subtle">{t('engine.cal.noEvidence')}</p>
          ) : (
            <ul className="flex flex-col divide-y divide-border">
              {evidence.categories.map((cat) => (
                <li key={cat.category} className="flex flex-wrap items-center justify-between gap-2 py-2 text-xs">
                  <span className="font-medium text-fg">{categoryText(cat.category)}</span>
                  <span className="flex items-center gap-2 text-fg-subtle tabular-nums">
                    <Badge variant={cat.state === 'verified' ? 'success' : cat.state === 'failed' ? 'destructive' : 'outline'}>{stateText(cat.state)}</Badge>
                    {cat.at && <span>{formatDay(new Date(cat.at))}</span>}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </Card>
      )}
    </div>
  );
}
