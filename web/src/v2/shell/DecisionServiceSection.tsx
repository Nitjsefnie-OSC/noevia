// Settings > Engine > Decision service (admin only, Piece C #12).
// Covers GET|PUT|DELETE /api/admin/decision-settings and POST /api/admin/decision-settings/test.
// Credential safety: never logs or echoes typed URLs (which may include credentials), rejects URLs
// containing credentials client-side without sending them, and always sets displayed values strictly
// from what the server returns after save or reset.

import { useCallback, useContext, useEffect, useId, useRef, useState } from 'react';
import { fetchAssignments } from '../../shared/models/assignments';
import { modelDisplayName } from '../../shared/model-display-name';
import { notifyModelsChanged } from '../../shared/models-changed';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import {
  DECISION_TIMEOUT_MAX, DECISION_TIMEOUT_MIN,
  decisionErrorKey, decisionMatchesSubmitted, fetchDecisionSettings, hasUrlCredentials,
  resetDecisionSettings, saveDecisionSettings, testDecisionSettings, type DecisionSettings,
} from '../data/admin-services-api';
import { SessionContext } from '../data/session';
import { useT, type V2Key } from '../i18n';
import '../i18n/common';
import '../i18n/settings';
import { cn } from '../lib/utils';
import { Section } from './settings-ui';

export function DecisionServiceSection() {
  const session = useContext(SessionContext);
  if (!session || session.user.role !== 'admin') return null;
  return <DecisionServiceBody />;
}

function modelLabel(id: string): string {
  return modelDisplayName(id);
}

function DecisionServiceBody() {
  const t = useT();
  const uid = useId();
  const [saved, setSaved] = useState<DecisionSettings | null>(null);
  const [url, setUrl] = useState('');
  const [timeoutText, setTimeoutText] = useState('1500');
  const [model, setModel] = useState('');
  const [models, setModels] = useState<string[]>([]);
  const [deploymentModel, setDeploymentModel] = useState('');
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<V2Key | null>(null);
  const [busy, setBusy] = useState<'save' | 'test' | 'reset' | null>(null);
  const busyRef = useRef(false);
  const [confirmReset, setConfirmReset] = useState(false);
  const [feedback, setFeedback] = useState<{ ok: boolean; key: V2Key } | null>(null);
  const seqRef = useRef(0);

  const applyServer = useCallback((cfg: DecisionSettings) => {
    setSaved(cfg);
    setUrl(cfg.url);
    setTimeoutText(String(cfg.timeoutMs));
    setModel(cfg.model);
  }, []);

  const load = useCallback(async () => {
    const mine = ++seqRef.current;
    setLoading(true);
    setLoadError(null);
    try {
      const [cfg, assign] = await Promise.all([
        fetchDecisionSettings(),
        fetchAssignments().catch(() => null),
      ]);
      if (mine !== seqRef.current) return;
      applyServer(cfg);
      const row = assign?.services.find((s) => s.id === 'decision');
      if (row?.models && row.models.length > 0) setModels(row.models);
      if (row?.deploymentModel) setDeploymentModel(row.deploymentModel);
    } catch (err) {
      if (mine !== seqRef.current) return;
      setLoadError(decisionErrorKey(err));
    } finally {
      if (mine === seqRef.current) setLoading(false);
    }
  }, [applyServer]);

  useEffect(() => {
    void load();
    return () => { seqRef.current += 1; };
  }, [load]);

  const validateLocal = (): { submitUrl: string; timeoutMs: number } | null => {
    const submitUrl = saved?.source === 'machine' ? saved.url : url.trim();
    if (!submitUrl) {
      setFeedback({ ok: false, key: 'settings.decision.errInput' });
      return null;
    }
    if (hasUrlCredentials(submitUrl)) {
      setFeedback({ ok: false, key: 'settings.decision.errUrl' });
      return null;
    }
    const parsed = Number(timeoutText);
    if (!Number.isInteger(parsed) || parsed < DECISION_TIMEOUT_MIN || parsed > DECISION_TIMEOUT_MAX) {
      setFeedback({ ok: false, key: 'settings.decision.errInput' });
      return null;
    }
    return { submitUrl, timeoutMs: parsed };
  };

  const handleSave = async () => {
    if (busyRef.current) return;
    const ok = validateLocal();
    if (!ok) return;
    busyRef.current = true;
    setBusy('save');
    setFeedback(null);
    try {
      const submitted = { url: ok.submitUrl, timeoutMs: ok.timeoutMs, model };
      const next = await saveDecisionSettings(submitted);
      applyServer(next);
      notifyModelsChanged();
      if (decisionMatchesSubmitted(submitted, next)) {
        setFeedback({ ok: true, key: 'settings.decision.saved' });
      } else {
        setFeedback({ ok: false, key: 'settings.decision.errNotApplied' });
      }
    } catch (err) {
      setFeedback({ ok: false, key: decisionErrorKey(err) });
      void fetchDecisionSettings().then(applyServer).catch(() => undefined);
    } finally {
      busyRef.current = false;
      setBusy(null);
    }
  };

  const handleTest = async () => {
    if (busyRef.current) return;
    const ok = validateLocal();
    if (!ok) return;
    busyRef.current = true;
    setBusy('test');
    setFeedback(null);
    try {
      await testDecisionSettings({ url: ok.submitUrl, timeoutMs: ok.timeoutMs, model });
      setFeedback({ ok: true, key: 'settings.decision.testReady' });
    } catch (err) {
      setFeedback({ ok: false, key: decisionErrorKey(err) });
    } finally {
      busyRef.current = false;
      setBusy(null);
    }
  };

  const handleReset = async () => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy('reset');
    setFeedback(null);
    try {
      const next = await resetDecisionSettings();
      applyServer(next);
      notifyModelsChanged();
      setFeedback({ ok: true, key: 'settings.decision.resetDone' });
    } catch (err) {
      setFeedback({ ok: false, key: decisionErrorKey(err) });
    } finally {
      busyRef.current = false;
      setBusy(null);
    }
  };

  if (loading && !saved) {
    return (
      <Section title={t('settings.decision.title')} hint={t('settings.decision.hint')}>
        <p role="status" className="text-xs text-fg-muted">{t('common.loading')}</p>
      </Section>
    );
  }

  if (loadError && !saved) {
    return (
      <Section title={t('settings.decision.title')} hint={t('settings.decision.hint')}>
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{t(loadError)}</p>
          <Button type="button" size="sm" variant="secondary" className="min-h-touch" onClick={() => void load()}>
            {t('common.tryAgain')}
          </Button>
        </div>
      </Section>
    );
  }

  if (!saved) return null;

  const urlId = `${uid}-decision-url`;
  const urlHelpId = `${uid}-decision-url-help`;
  const timeoutId = `${uid}-decision-timeout`;
  const timeoutHelpId = `${uid}-decision-timeout-help`;
  const modelId = `${uid}-decision-model`;
  const sourceKey: V2Key =
    saved.source === 'machine'
      ? 'settings.decision.sourceMachine'
      : saved.source === 'admin'
        ? 'settings.decision.sourceAdmin'
        : 'settings.decision.sourceDefault';

  const machineLocked = saved.source === 'machine';
  const dirty = (!machineLocked && url.trim() !== saved.url) || timeoutText !== String(saved.timeoutMs) || model !== saved.model;

  return (
    <Section title={t('settings.decision.title')} hint={t('settings.decision.hint')}>
      <form
        data-admin-decision=""
        className="flex min-w-0 flex-col gap-3 rounded-lg bg-surface p-3.5"
        onSubmit={(e) => { e.preventDefault(); void handleSave(); }}
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <Badge variant={saved.source === 'admin' ? 'brand' : 'outline'} className="max-w-full whitespace-normal break-words" data-decision-source="">
            {t(sourceKey)}
          </Badge>
        </div>

        <div className="flex min-w-0 flex-col gap-1.5">
          <label htmlFor={urlId} className="text-xs text-fg-muted">{t('settings.decision.urlLabel')}</label>
          <Input
            id={urlId}
            data-decision-url=""
            type="url"
            inputMode="url"
            autoComplete="off"
            spellCheck={false}
            aria-describedby={urlHelpId}
            placeholder={t('settings.decision.urlPlaceholder')}
            className="min-h-touch w-full min-w-0"
            value={machineLocked ? saved.url : url}
            readOnly={machineLocked}
            disabled={busy !== null || machineLocked}
            onChange={(e) => { if (!machineLocked) { setUrl(e.target.value); setFeedback(null); } }}
          />
          <p id={urlHelpId} data-decision-machine-note={machineLocked ? '' : undefined} className="break-words text-xs text-fg-subtle">
            {t(machineLocked ? 'settings.decision.machineLockedNote' : 'settings.decision.urlHelp')}
          </p>
        </div>

        <div className="flex min-w-0 flex-wrap gap-3">
          <div className="flex min-w-0 flex-1 basis-36 flex-col gap-1.5">
            <label htmlFor={timeoutId} className="text-xs text-fg-muted">{t('settings.decision.timeoutLabel')}</label>
            <Input
              id={timeoutId}
              data-decision-timeout=""
              type="number"
              min={DECISION_TIMEOUT_MIN}
              max={DECISION_TIMEOUT_MAX}
              step={50}
              aria-describedby={timeoutHelpId}
              className="min-h-touch w-full min-w-0"
              value={timeoutText}
              disabled={busy !== null}
              onChange={(e) => { setTimeoutText(e.target.value); setFeedback(null); }}
            />
            <p id={timeoutHelpId} className="break-words text-xs text-fg-subtle">{t('settings.decision.timeoutHelp')}</p>
          </div>

          <div className="flex min-w-0 flex-1 basis-40 flex-col gap-1.5">
            <label htmlFor={modelId} className="text-xs text-fg-muted">{t('settings.decision.modelLabel')}</label>
            <select
              id={modelId}
              data-decision-model=""
              value={model}
              disabled={busy !== null}
              onChange={(e) => { setModel(e.target.value); setFeedback(null); }}
              className="min-h-touch w-full min-w-0 rounded-md bg-field px-2.5 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand disabled:opacity-60"
            >
              <option value="">
                {deploymentModel
                  ? t('settings.decision.modelAutoNamed', { model: modelLabel(deploymentModel) })
                  : t('settings.decision.modelAuto')}
              </option>
              {models.map((id) => (
                <option key={id} value={id}>{modelLabel(id)}</option>
              ))}
              {model && !models.includes(model) && (
                <option value={model}>{modelLabel(model)}</option>
              )}
            </select>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2 pt-0.5">
          <Button
            type="submit"
            size="sm"
            className="min-h-touch"
            disabled={busy !== null || !dirty}
            data-decision-save=""
          >
            {busy === 'save' ? t('common.saving') : t('common.save')}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="secondary"
            className="min-h-touch"
            disabled={busy !== null || !url.trim()}
            data-decision-test=""
            onClick={() => void handleTest()}
          >
            {busy === 'test' ? t('settings.decision.testing') : t('settings.decision.testBtn')}
          </Button>
          {saved.source === 'admin' && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="min-h-touch"
              disabled={busy !== null}
              data-decision-reset=""
              onClick={() => setConfirmReset(true)}
            >
              {busy === 'reset' ? t('settings.decision.resetting') : t('settings.decision.resetBtn')}
            </Button>
          )}
        </div>

        {feedback && (
          <p
            role={feedback.ok ? 'status' : 'alert'}
            data-decision-feedback=""
            className={cn('break-words text-xs', feedback.ok ? 'text-fg-muted' : 'text-danger')}
          >
            {t(feedback.key)}
          </p>
        )}
      </form>

      <AlertDialog open={confirmReset} onOpenChange={(open) => { if (!open) setConfirmReset(false); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('settings.decision.confirmResetTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{t('settings.decision.confirmResetBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel className="min-h-touch">{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className="min-h-touch"
              onClick={() => { setConfirmReset(false); void handleReset(); }}
            >
              {t('settings.decision.resetBtn')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Section>
  );
}
