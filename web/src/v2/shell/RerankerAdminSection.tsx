// Settings > Engine > Search reranker (admin only, Piece C #11).
// Covers GET|PUT|DELETE /api/models/reranker: enable/disable, choose reranker model, and reset to default.
// Preserves a saved choice even when no longer offered so turning off never drops it (#1816).

import { useCallback, useContext, useEffect, useId, useRef, useState } from 'react';
import { modelDisplayName } from '../../shared/model-display-name';
import { notifyModelsChanged } from '../../shared/models-changed';
import { Badge } from '../components/ui/badge';
import { Button, buttonVariants } from '../components/ui/button';
import { Switch } from '../components/ui/switch';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import {
  fetchRerankerConfig, rerankerErrorKey, resetRerankerConfig, saveRerankerConfig,
  type RerankerConfig,
} from '../data/admin-services-api';
import { SessionContext } from '../data/session';
import { useT, type V2Key } from '../i18n';
import '../i18n/common';
import '../i18n/settings';
import { cn } from '../lib/utils';
import { Section } from './settings-ui';

type ConfirmKind = 'turnOff' | 'switchModel' | 'reset' | null;

export function RerankerAdminSection() {
  const session = useContext(SessionContext);
  if (!session || session.user.role !== 'admin') return null;
  return <RerankerAdminBody />;
}

function RerankerAdminBody() {
  const t = useT();
  const uid = useId();
  const [saved, setSaved] = useState<RerankerConfig | null>(null);
  const [enabled, setEnabled] = useState(false);
  const [choice, setChoice] = useState('');
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<V2Key | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [confirm, setConfirm] = useState<ConfirmKind>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [feedback, setFeedback] = useState<{ ok: boolean; key: V2Key } | null>(null);
  const seqRef = useRef(0);

  const openConfirm = (kind: Exclude<ConfirmKind, null>) => {
    setConfirm(kind);
    setDialogOpen(true);
  };

  const applyServer = useCallback((cfg: RerankerConfig) => {
    setSaved(cfg);
    setEnabled(cfg.enabled);
    setChoice(cfg.choice ?? '');
  }, []);

  const load = useCallback(async () => {
    const mine = ++seqRef.current;
    setLoading(true);
    setLoadError(null);
    try {
      const cfg = await fetchRerankerConfig();
      if (mine !== seqRef.current) return;
      applyServer(cfg);
    } catch (err) {
      if (mine !== seqRef.current) return;
      setLoadError(rerankerErrorKey(err));
    } finally {
      if (mine === seqRef.current) setLoading(false);
    }
  }, [applyServer]);

  useEffect(() => {
    void load();
    return () => { seqRef.current += 1; };
  }, [load]);

  const doSave = async () => {
    if (busyRef.current || !saved) return;
    busyRef.current = true;
    setBusy(true);
    setFeedback(null);
    try {
      const offered = saved.options.some((o) => o.id === choice);
      // When turning off with a choice that is no longer offered, omit `choice` so the server retains it.
      const sendChoice = !enabled && choice && !offered ? undefined : (choice || null);
      const next = await saveRerankerConfig(enabled, sendChoice);
      applyServer(next);
      notifyModelsChanged();
      setFeedback({ ok: true, key: 'settings.reranker.saved' });
    } catch (err) {
      setFeedback({ ok: false, key: rerankerErrorKey(err) });
      void fetchRerankerConfig().then(applyServer).catch(() => undefined);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const doReset = async () => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setFeedback(null);
    try {
      const next = await resetRerankerConfig();
      applyServer(next);
      notifyModelsChanged();
      setFeedback({ ok: true, key: 'settings.reranker.resetDone' });
    } catch (err) {
      setFeedback({ ok: false, key: rerankerErrorKey(err) });
      void fetchRerankerConfig().then(applyServer).catch(() => undefined);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  if (loading && !saved) {
    return (
      <Section title={t('settings.reranker.title')} hint={t('settings.reranker.hint')}>
        <p role="status" className="text-xs text-fg-muted">{t('common.loading')}</p>
      </Section>
    );
  }

  if (loadError && !saved) {
    return (
      <Section title={t('settings.reranker.title')} hint={t('settings.reranker.hint')}>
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

  const savedChoice = saved.choice ?? '';
  const hasSavedOffList = Boolean(choice) && !saved.options.some((o) => o.id === choice);
  const canTurnOn = saved.options.length > 0;
  const effectiveChoice = choice || '';
  const dirty = enabled !== saved.enabled || effectiveChoice !== savedChoice;
  const needsChoice = enabled && !effectiveChoice;
  const selectId = `${uid}-reranker-choice`;

  const requestSave = () => {
    if (busy || !dirty || needsChoice) return;
    if (saved.enabled && !enabled) {
      openConfirm('turnOff');
      return;
    }
    if (saved.enabled && enabled && savedChoice && effectiveChoice !== savedChoice) {
      openConfirm('switchModel');
      return;
    }
    void doSave();
  };

  const confirmText = confirm === 'turnOff'
    ? {
        title: t('settings.reranker.confirmOffTitle'),
        body: t('settings.reranker.confirmOffBody'),
        cta: t('settings.reranker.confirmOffAction'),
        destructive: true,
      }
    : confirm === 'switchModel'
      ? {
          title: t('settings.reranker.confirmSwitchTitle'),
          body: t('settings.reranker.confirmSwitchBody'),
          cta: t('common.save'),
          destructive: false,
        }
      : confirm === 'reset'
        ? {
            title: t('settings.reranker.confirmResetTitle'),
            body: t('settings.reranker.confirmResetBody'),
            cta: t('settings.reranker.resetBtn'),
            destructive: false,
          }
        : null;

  return (
    <Section title={t('settings.reranker.title')} hint={t('settings.reranker.hint')}>
      <div data-admin-reranker="" className="flex min-w-0 flex-col gap-3 rounded-lg bg-surface p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <Badge variant={saved.source === 'admin' ? 'brand' : 'outline'} className="max-w-full whitespace-normal break-words" data-reranker-source="">
            {t(saved.source === 'admin' ? 'settings.reranker.sourceAdmin' : 'settings.reranker.sourceDefault')}
          </Badge>
        </div>

        <div className="flex min-h-touch flex-wrap items-center justify-between gap-3">
          <span className="flex min-w-0 flex-1 basis-40 flex-col">
            <span className="text-sm text-fg">{t('settings.reranker.enableLabel')}</span>
            <span className="break-words text-xs text-fg-subtle">{t('settings.reranker.enableHint')}</span>
          </span>
          <Switch
            data-reranker-switch=""
            aria-label={t('settings.reranker.enableLabel')}
            className="relative before:absolute before:-inset-y-3 before:inset-x-0"
            checked={enabled}
            disabled={busy || (!enabled && !canTurnOn)}
            onCheckedChange={(next) => {
              setEnabled(next);
              if (next && !choice && saved.options[0]) setChoice(saved.options[0].id);
              setFeedback(null);
            }}
          />
        </div>

        {saved.options.length === 0 ? (
          <p className="text-xs text-fg-muted">{t('settings.reranker.empty')}</p>
        ) : (
          <div className="flex min-w-0 flex-col gap-1.5">
            <label htmlFor={selectId} className="text-xs text-fg-muted">{t('settings.reranker.modelLabel')}</label>
            <select
              id={selectId}
              data-reranker-select=""
              value={choice}
              disabled={busy}
              onChange={(e) => { setChoice(e.target.value); setFeedback(null); }}
              className="min-h-touch w-full min-w-0 rounded-md bg-field px-2.5 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand disabled:opacity-60"
            >
              {!choice && <option value="">{t('settings.reranker.choosePlaceholder')}</option>}
              {hasSavedOffList && (
                <option value={choice}>{t('settings.reranker.unavailableOption', { model: choice })}</option>
              )}
              {saved.options.map((opt) => (
                <option key={opt.id} value={opt.id}>
                  {modelDisplayName(opt.model)}
                </option>
              ))}
            </select>
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2 pt-0.5">
          <Button
            type="button"
            size="sm"
            className="min-h-touch"
            disabled={busy || !dirty || needsChoice}
            data-reranker-save=""
            onClick={requestSave}
          >
            {busy ? t('common.saving') : t('common.save')}
          </Button>
          {saved.source === 'admin' && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="min-h-touch"
              disabled={busy}
              data-reranker-reset=""
              onClick={() => openConfirm('reset')}
            >
              {t('settings.reranker.resetBtn')}
            </Button>
          )}
        </div>

        {feedback && (
          <p
            role={feedback.ok ? 'status' : 'alert'}
            data-reranker-feedback=""
            className={cn('break-words text-xs', feedback.ok ? 'text-fg-muted' : 'text-danger')}
          >
            {t(feedback.key)}
          </p>
        )}
      </div>

      <AlertDialog open={dialogOpen && confirmText !== null} onOpenChange={setDialogOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{confirmText?.title}</AlertDialogTitle>
            <AlertDialogDescription>{confirmText?.body}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel className="min-h-touch">{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={cn(confirmText?.destructive ? buttonVariants({ variant: 'destructive' }) : undefined, 'min-h-touch')}
              onClick={() => {
                const action = confirm;
                setDialogOpen(false);
                if (action === 'reset') void doReset();
                else if (action === 'turnOff' || action === 'switchModel') void doSave();
              }}
            >
              {confirmText?.cta}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Section>
  );
}
