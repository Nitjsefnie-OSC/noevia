import { useCallback, useEffect, useRef, useState } from 'react';
import {
  cancelCalibration, fetchCalibration, fetchModelEvidence, importModelEvidence,
  recheckModelVision, startCalibration,
  type CalibrationState, type ModelEvidence,
} from '../../shared/api';
import { plainError } from '../lib/errors';
import { cn } from '../lib/utils';
import { Button, buttonVariants } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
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

function evidenceErrorText(e: unknown, fallback: string, t: ReturnType<typeof useT>): string {
  const status = (e as { status?: number } | null)?.status;
  if (status === 401 || status === 403) return t('engine.ev.errForbidden');
  if (status === 404) return t('engine.ev.errUnavailable');
  if (status === 409 || status === 503) return t('engine.ev.errBusy');
  return fallback;
}

/** F7: Native calibration runner (GET/POST /api/models/calibration, POST /api/models/calibration/cancel) and measured/external model evidence (GET /api/models/evidence, POST /import, POST /recheck). */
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

  const [importing, setImporting] = useState(false);
  const [importNotice, setImportNotice] = useState<{ ok: boolean; text: string } | null>(null);
  const [rechecking, setRechecking] = useState(false);
  const [confirmVision, setConfirmVision] = useState(false);
  const [visionNotice, setVisionNotice] = useState<{ ok: boolean; text: string } | null>(null);

  const mountedRef = useRef(true);
  const importingRef = useRef(false);
  const recheckingRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; };
  }, []);

  const loadCalibration = useCallback(async () => {
    try {
      const data = await fetchCalibration(model);
      if (!mountedRef.current) return;
      setCal(data);
      setUnavailable(false);
      setCalError(null);
    } catch (e) {
      if (!mountedRef.current) return;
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
      const ev = await fetchModelEvidence(model);
      if (mountedRef.current) setEvidence(ev);
    } catch {
      if (mountedRef.current) setEvidence(null);
    }
  }, [model]);

  useEffect(() => {
    setCal(null);
    setUnavailable(false);
    setCalError(null);
    setEvidence(null);
    setImportNotice(null);
    setVisionNotice(null);
    setConfirmVision(false);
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

  const onImportEvidence = async () => {
    if (!model || importingRef.current) return;
    importingRef.current = true;
    setImporting(true);
    setImportNotice(null);
    try {
      const updated = await importModelEvidence(model);
      if (!mountedRef.current) return;
      setEvidence(updated);
      setImportNotice({
        ok: true,
        text: updated.external?.state === 'reported' ? t('engine.ev.importUpdated') : t('engine.ev.importNoSource'),
      });
    } catch (e) {
      if (!mountedRef.current) return;
      setImportNotice({ ok: false, text: evidenceErrorText(e, t('engine.ev.importFailed'), t) });
    } finally {
      importingRef.current = false;
      if (mountedRef.current) setImporting(false);
    }
  };

  const onRecheckVision = async () => {
    if (!model || recheckingRef.current) return;
    recheckingRef.current = true;
    setRechecking(true);
    setVisionNotice(null);
    try {
      const updated = await recheckModelVision(model);
      if (!mountedRef.current) return;
      setEvidence(updated);
      setConfirmVision(false);
      setVisionNotice({ ok: true, text: t('engine.ev.rechecked') });
    } catch (e) {
      if (!mountedRef.current) return;
      setConfirmVision(false);
      setVisionNotice({ ok: false, text: evidenceErrorText(e, t('engine.ev.recheckFailed'), t) });
    } finally {
      recheckingRef.current = false;
      if (mountedRef.current) setRechecking(false);
    }
  };

  const job = cal?.job ?? null;
  const history = cal?.history ?? [];
  const external = evidence?.external ?? null;

  return (
    <div className="flex flex-col gap-4" data-engine-calibration>
      <Card className="bg-field/50">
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
        <Card data-model-evidence className="bg-field/50">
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
                <li key={cat.category} className="flex flex-col gap-1.5 py-2 text-xs" data-evidence-category={cat.category}>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="font-medium text-fg">{categoryText(cat.category)}</span>
                    <span className="flex flex-wrap items-center gap-2 text-fg-subtle tabular-nums">
                      <Badge variant={cat.state === 'verified' ? 'success' : cat.state === 'failed' ? 'destructive' : 'outline'}>
                        {stateText(cat.state)}
                      </Badge>
                      {cat.at && <span>{formatDay(new Date(cat.at))}</span>}
                      {cat.category === 'vision' && (
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          className="min-h-touch"
                          data-evidence-recheck-vision=""
                          disabled={rechecking || running}
                          onClick={() => { setVisionNotice(null); setConfirmVision(true); }}
                        >
                          {rechecking ? t('engine.ev.rechecking') : t('engine.ev.recheckVision')}
                        </Button>
                      )}
                    </span>
                  </div>
                  {cat.limitations.length > 0 && cat.state !== 'unverified' && (
                    <p className="text-fg-subtle">{cat.limitations.join(' · ')}</p>
                  )}
                </li>
              ))}
            </ul>
          )}
          {visionNotice && (
            <p role={visionNotice.ok ? 'status' : 'alert'} data-evidence-vision-notice="" className={cn('text-xs', visionNotice.ok ? 'text-fg-muted' : 'text-danger')}>
              {visionNotice.text}
            </p>
          )}

          {/* External model-card evidence & re-import */}
          <div className="flex flex-col gap-2 border-t border-border pt-3 text-xs" data-evidence-external="">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="font-medium text-fg">{t('engine.ev.cardTitle')}</h3>
                {external && (
                  <Badge variant={external.state === 'reported' ? 'success' : 'outline'} data-evidence-external-state={external.state}>
                    {stateText(external.state)}
                  </Badge>
                )}
              </div>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="min-h-touch"
                data-evidence-import=""
                disabled={importing}
                onClick={() => void onImportEvidence()}
              >
                {importing ? t('engine.ev.importing') : t('engine.ev.import')}
              </Button>
            </div>
            {external?.value?.license && (
              <p className="text-fg-muted">{t('engine.ev.license', { license: external.value.license })}</p>
            )}
            {external?.at && (
              <p className="text-fg-subtle">{t('engine.ev.retrieved', { date: formatDay(new Date(external.at)) })}</p>
            )}
            {external?.value?.cardExcerpt && (
              <p className="break-words text-fg-muted">{external.value.cardExcerpt}</p>
            )}
            {external?.value?.evaluationClaims && external.value.evaluationClaims.length > 0 && (
              <ul className="flex flex-col gap-0.5 text-fg-muted">
                {external.value.evaluationClaims.map((c, idx) => (
                  <li key={idx} className="break-words">
                    {[c.task, c.dataset, c.metric, c.value != null ? String(c.value) : ''].filter(Boolean).join(' · ')}
                  </li>
                ))}
              </ul>
            )}
            {external?.provenance?.sourceUrl && (
              <p className="break-all text-fg-subtle">{t('engine.ev.source', { url: external.provenance.sourceUrl })}</p>
            )}
            {(!external || external.state === 'unverified' || external.state === 'unavailable') && (
              <p className="text-fg-subtle">{t('engine.ev.cardEmpty')}</p>
            )}
            {importNotice && (
              <p role={importNotice.ok ? 'status' : 'alert'} data-evidence-import-notice="" className={cn(importNotice.ok ? 'text-fg-muted' : 'text-danger')}>
                {importNotice.text}
              </p>
            )}
          </div>
        </Card>
      )}

      {/* Confirmation dialog before GPU-occupying 1x1 vision probe */}
      <AlertDialog open={confirmVision} onOpenChange={(o) => { if (!o && !rechecking) setConfirmVision(false); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle className="break-words">{t('engine.ev.recheckConfirmTitle', { model })}</AlertDialogTitle>
            <AlertDialogDescription>{t('engine.ev.recheckConfirmBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter className="flex-wrap">
            <AlertDialogCancel disabled={rechecking}>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={buttonVariants({ variant: 'default' })}
              data-evidence-recheck-confirm=""
              disabled={rechecking}
              onClick={(e) => { e.preventDefault(); void onRecheckVision(); }}
            >
              {rechecking ? t('engine.ev.rechecking') : t('engine.ev.recheckConfirmGo')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
