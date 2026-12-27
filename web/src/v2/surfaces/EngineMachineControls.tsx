import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { ChevronDown, ChevronRight, Loader2 } from 'lucide-react';
import { Button, buttonVariants } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import {
  abortMachineTune, fetchMachineModels, fetchMachineTune, MachineError, startMachineTune,
  type Machine, type MachineMeasured, type MachineService, type MachineServiceId, type MachineTuneStatus,
} from '../../shared/machines-api';
import { useT, type V2Key } from '../i18n';
import { formatCount, formatFixed } from '../i18n/format';
import '../i18n/engine';
import '../i18n/common';

export const TUNABLE_MACHINE_SERVICES: readonly MachineServiceId[] = ['chatFast', 'chatSmart', 'chatCode', 'chatCreative', 'vision'];
const SERVICE_KEY: Record<MachineServiceId, V2Key> = {
  chatFast: 'engine.svc.chatFast', chatSmart: 'engine.svc.chatSmart', chatCode: 'engine.svc.chatCode',
  chatCreative: 'engine.svc.chatCreative', vision: 'engine.svc.vision', decision: 'engine.svc.decision',
  sensitivity: 'engine.svc.sensitivity', embedding: 'engine.svc.embedding', reranker: 'engine.svc.reranker',
  ocr: 'engine.svc.ocr', documents: 'engine.svc.documents',
};

function parsePort(raw: string): number | null {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const n = Number(trimmed);
  return Number.isInteger(n) && n >= 1 && n <= 65535 ? n : null;
}

function machineErrText(e: unknown, fallback: string, t: ReturnType<typeof useT>): string {
  if (e instanceof MachineError) {
    if (e.status === 401 || e.status === 403) return t('engine.mach.errForbidden');
    switch (e.code) {
      case 'invalidPort': return t('engine.mach.errPort');
      case 'publicAddress': return t('engine.mach.errPublicAddress');
      case 'machineUnreachable': return t('engine.mach.errUnreachable');
      case 'unknownMachine': return t('engine.mach.errUnknown');
      case 'machineDisabled': return t('engine.mach.errDisabled');
      case 'tuneRunning': return t('engine.mach.errTuneRunning');
      case 'machineBusy': return t('engine.mach.errBusy');
      case 'notOnMachine': return t('engine.mach.errNotOnMachine');
      default: break;
    }
  }
  return fallback;
}

function tuneOutcomeText(s: MachineTuneStatus, t: ReturnType<typeof useT>): string {
  const machine = s.machine.name;
  if (s.state === 'done') return t('engine.mach.tuneDone', { model: s.model, machine });
  if (s.state === 'aborted') return t('engine.mach.tuneAborted');
  if (s.state === 'interrupted') return t('engine.mach.tuneInterrupted', { machine });
  if (s.code === 'stepTimeout' || s.code === 'runTimeout') return t('engine.mach.tuneTimeout', { machine });
  return t('engine.mach.tuneFailed', { machine });
}

/** Shared hook for remote-machine tuning state (GET /api/models/machines?tune=1, start, abort). */
export function useRemoteMachineTune(onFinished: () => void, enabled = true) {
  const t = useT();
  const [tune, setTune] = useState<MachineTuneStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const busyRef = useRef(false);
  const mountedRef = useRef(true);
  const wasRunningRef = useRef(false);
  const onFinishedRef = useRef(onFinished);
  onFinishedRef.current = onFinished;

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; };
  }, []);

  const refresh = useCallback(async () => {
    try {
      const next = await fetchMachineTune();
      if (!mountedRef.current) return;
      setTune(next);
      const nowRunning = next?.state === 'running';
      if (wasRunningRef.current && !nowRunning) onFinishedRef.current();
      wasRunningRef.current = nowRunning;
    } catch {
      // Older server or transient poll error: stay calm and keep last known state.
    }
  }, []);

  useEffect(() => {
    if (enabled) void refresh();
  }, [enabled, refresh]);

  const running = tune?.state === 'running';
  useEffect(() => {
    if (!running) return;
    const id = window.setInterval(() => { void refresh(); }, 2500);
    return () => window.clearInterval(id);
  }, [running, refresh]);

  const start = async (service: MachineServiceId): Promise<boolean> => {
    if (busyRef.current || running) return false;
    busyRef.current = true;
    setBusy(true);
    setError('');
    try {
      const next = await startMachineTune(service);
      if (!mountedRef.current) return false;
      setTune(next);
      wasRunningRef.current = next.state === 'running';
      return true;
    } catch (e) {
      if (mountedRef.current) setError(machineErrText(e, t('engine.mach.tuneStartFailed'), t));
      return false;
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const abort = async () => {
    if (busyRef.current || !running) return;
    busyRef.current = true;
    setBusy(true);
    setError('');
    try {
      const next = await abortMachineTune();
      if (!mountedRef.current) return;
      setTune(next);
      wasRunningRef.current = next?.state === 'running';
    } catch (e) {
      if (mountedRef.current) setError(machineErrText(e, t('engine.mach.tuneAbortFailed'), t));
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  return { tune, running, busy, error, setError, start, abort };
}

/** Running remote-machine measurement banner with always-available Stop button. */
export function MachineTuneRunningBanner({
  tune, busy, onAbort,
}: { tune: MachineTuneStatus; busy: boolean; onAbort: () => void }) {
  const t = useT();
  const roleLabel = t(SERVICE_KEY[tune.service] ?? 'engine.svc.chatFast');
  return (
    <div
      role="status"
      data-machine-tune-running=""
      className="flex flex-wrap items-center justify-between gap-3 rounded-lg bg-surface px-3 py-2.5 text-xs"
    >
      <div className="flex min-w-0 flex-1 items-center gap-2">
        <Loader2 className="size-4 shrink-0 text-brand motion-safe:animate-spin" aria-hidden />
        <div className="min-w-0 flex-1">
          <p className="font-medium text-fg break-words">
            {t('engine.mach.tuneRunningLine', {
              machine: tune.machine.name,
              role: roleLabel,
              model: tune.model || roleLabel,
            })}
          </p>
          {tune.steps > 0 && (
            <p className="tabular-nums text-fg-muted">
              {t('engine.mach.tuneStepProgress', {
                index: String(tune.stepIndex),
                total: String(tune.steps),
              })}
            </p>
          )}
        </div>
      </div>
      <Button
        type="button"
        size="sm"
        variant="destructive"
        className="min-h-touch shrink-0"
        data-machine-tune-abort=""
        disabled={busy}
        onClick={onAbort}
      >
        {busy ? t('engine.mach.tuneStopping') : t('engine.mach.tuneStop')}
      </Button>
    </div>
  );
}

/** Per-remote-machine controls: inspect served models on a port + start/view speed measurements for assigned chat/vision roles. */
export function MachineRemoteControls({
  machine,
  label,
  services,
  measured,
  tune,
  tuneRunning,
  tuneBusy,
  onStartTune,
}: {
  machine: Machine;
  label: string;
  services: MachineService[];
  measured?: Partial<Record<MachineServiceId, MachineMeasured>>;
  tune: MachineTuneStatus | null;
  tuneRunning: boolean;
  tuneBusy: boolean;
  onStartTune: (service: MachineServiceId) => Promise<boolean>;
}) {
  const t = useT();
  const panelId = useId();
  const portId = useId();
  const defaultPort = String(services.find((s) => typeof s.port === 'number' && s.port > 0)?.port ?? 8080);

  const [modelsOpen, setModelsOpen] = useState(false);
  const [portText, setPortText] = useState(defaultPort);
  const [checking, setChecking] = useState(false);
  const [models, setModels] = useState<string[] | null>(null);
  const [modelsError, setModelsError] = useState('');
  const [confirmService, setConfirmService] = useState<MachineService | null>(null);
  const lastConfirmRef = useRef<MachineService | null>(null);
  if (confirmService) lastConfirmRef.current = confirmService;
  const dialogService = confirmService ?? lastConfirmRef.current;

  const tunable = services.filter((sv) => TUNABLE_MACHINE_SERVICES.includes(sv.id));
  const disabled = machine.enabled === false;

  const checkModels = async () => {
    const port = parsePort(portText);
    if (port === null) {
      setModelsError(t('engine.mach.errPort'));
      return;
    }
    setChecking(true);
    setModelsError('');
    try {
      const list = await fetchMachineModels(machine.id, port);
      setModels(list);
    } catch (e) {
      setModels(null);
      setModelsError(machineErrText(e, t('engine.mach.modelsFailed'), t));
    } finally {
      setChecking(false);
    }
  };

  return (
    <div className="flex min-w-0 flex-col gap-2 border-t border-border pt-2" data-machine-remote={machine.id}>
      {/* Served models check */}
      <div className="flex flex-col gap-2" data-machine-models={machine.id}>
        <button
          type="button"
          data-machine-models-toggle={machine.id}
          aria-expanded={modelsOpen}
          aria-controls={modelsOpen ? panelId : undefined}
          onClick={() => setModelsOpen((v) => !v)}
          className="inline-flex min-h-touch items-center gap-1.5 self-start text-xs font-medium text-fg-muted hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          {modelsOpen ? <ChevronDown className="size-3.5 shrink-0" aria-hidden /> : <ChevronRight className="size-3.5 shrink-0" aria-hidden />}
          <span>{t('engine.mach.servedModels')}</span>
        </button>

        {modelsOpen && (
          <div id={panelId} className="flex flex-col gap-2 rounded-md bg-bg p-2.5 text-xs">
            <div className="flex flex-wrap items-end gap-2">
              <label htmlFor={portId} className="flex flex-col gap-1 text-fg-muted">
                <span>{t('engine.mach.portLabel')}</span>
                <Input
                  id={portId}
                  inputMode="numeric"
                  value={portText}
                  disabled={checking}
                  data-machine-port={machine.id}
                  onChange={(e) => { setPortText(e.target.value); setModelsError(''); }}
                  className="min-h-touch w-24 font-mono text-xs"
                />
              </label>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="min-h-touch"
                data-machine-check-models={machine.id}
                disabled={checking}
                onClick={() => void checkModels()}
              >
                {checking ? t('engine.mach.checkingModels') : t('engine.mach.checkModels')}
              </Button>
            </div>
            {modelsError && <p role="alert" className="text-danger">{modelsError}</p>}
            {models !== null && models.length === 0 && (
              <p className="text-fg-subtle">{t('engine.mach.modelsEmpty', { port: portText.trim() })}</p>
            )}
            {models !== null && models.length > 0 && (
              <ul data-machine-models-list={machine.id} aria-label={t('engine.mach.servedModels')} className="flex flex-wrap gap-1.5">
                {models.map((id) => (
                  <li key={id} className="max-w-full truncate rounded-md bg-field px-2 py-1 font-mono text-xs text-fg" title={id}>
                    {id}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
      </div>

      {/* Assigned chat/vision roles tuning controls */}
      {tunable.length > 0 && (
        <div className="flex flex-col gap-2 border-t border-border pt-2" data-machine-tune-controls={machine.id}>
          {tunable.map((sv) => {
            const roleLabel = t(SERVICE_KEY[sv.id] ?? 'engine.svc.chatFast');
            const m = measured?.[sv.id];
            const saved = m?.tune;
            const lastForService = tune && tune.service === sv.id && tune.machine.id === machine.id && tune.state !== 'running' ? tune : null;
            return (
              <div key={sv.id} className="flex flex-col gap-1.5 rounded-md bg-bg p-2 text-xs" data-machine-tune-row={sv.id}>
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex min-w-0 flex-1 basis-36 flex-wrap items-baseline gap-x-2">
                    <span className="font-medium text-fg">{roleLabel}</span>
                    {sv.model && <span className="break-words font-mono text-fg-subtle">{sv.model}</span>}
                  </div>
                  {!tuneRunning && !disabled && (
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      className="min-h-touch shrink-0"
                      data-machine-tune-start={sv.id}
                      disabled={tuneBusy}
                      onClick={() => setConfirmService(sv)}
                    >
                      {t('engine.mach.measureSpeed')}
                    </Button>
                  )}
                  {disabled && <Badge variant="outline">{t('engine.mach.disabledBadge')}</Badge>}
                </div>
                {saved && (
                  <p className="tabular-nums text-fg-muted" data-machine-tune-result={sv.id}>
                    {saved.decode.tokensPerSecond != null
                      ? t('engine.tune.tokS', { n: formatFixed(saved.decode.tokensPerSecond, 1) })
                      : t('engine.mach.measuredLabel')}
                    {saved.contextTokens != null ? ` · ${t('engine.est.tokens', { n: formatCount(saved.contextTokens, undefined, 0) })}` : ''}
                  </p>
                )}
                {saved && saved.recommendations.length > 0 && (
                  <ul className="flex flex-col gap-0.5 text-fg-subtle">
                    {saved.recommendations.map((rec, i) => (
                      <li key={i} className="font-mono break-all">{rec.flag}</li>
                    ))}
                  </ul>
                )}
                {lastForService && (
                  <p role="status" data-machine-tune-outcome={sv.id} className="text-fg-subtle">
                    {tuneOutcomeText(lastForService, t)}
                  </p>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* Confirmation dialog before sending GPU measurement probes to remote machine */}
      <AlertDialog open={!!confirmService} onOpenChange={(o) => { if (!o && !tuneBusy) setConfirmService(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle className="break-words">
              {t('engine.mach.tuneConfirmTitle', { machine: label })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t('engine.mach.tuneConfirmBody', {
                machine: label,
                model: dialogService?.model || (dialogService ? t(SERVICE_KEY[dialogService.id] ?? 'engine.svc.chatFast') : ''),
              })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter className="flex-wrap">
            <AlertDialogCancel disabled={tuneBusy}>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={buttonVariants({ variant: 'default' })}
              data-machine-tune-confirm-go=""
              disabled={tuneBusy}
              onClick={(e) => {
                e.preventDefault();
                if (!confirmService) return;
                const svc = confirmService.id;
                void onStartTune(svc).then(() => setConfirmService(null));
              }}
            >
              {tuneBusy ? t('engine.tune.starting') : t('engine.mach.tuneConfirmStart')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
