// Settings > Privacy > Allowed routing modes (admin only, Piece C #15).
// Covers PUT /api/routing-mode/allowed.
// Turning "local" off or allowing "cloud" (or "hybrid") changes where words are sent:
// says so plainly in one sentence and asks once before saving.

import { useContext, useEffect, useRef, useState } from 'react';
import type { RoutingModeId } from '../../shared/api';
import { Button, buttonVariants } from '../components/ui/button';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import {
  ROUTING_MODES, routingAllowedErrorKey, routingChangeImpact, saveAllowedRoutingModes,
  type RoutingPolicyImpact,
} from '../data/admin-services-api';
import { SessionContext } from '../data/session';
import { useT, type V2Key } from '../i18n';
import '../i18n/common';
import '../i18n/settings';
import { cn } from '../lib/utils';
import { Section } from './settings-ui';

const MODE_LABEL: Record<RoutingModeId, V2Key> = {
  local: 'settings.privacy.modeLocal',
  hybrid: 'settings.privacy.modeHybrid',
  cloud: 'settings.privacy.modeCloud',
};

const MODE_DESC: Record<RoutingModeId, V2Key> = {
  local: 'settings.routingAllowed.localHint',
  hybrid: 'settings.routingAllowed.hybridHint',
  cloud: 'settings.routingAllowed.cloudHint',
};

const sameModes = (a: readonly RoutingModeId[], b: readonly RoutingModeId[]): boolean =>
  a.length === b.length && a.every((m, i) => b[i] === m);

export function AllowedRoutingModesSection({
  allowed,
  onSaved,
  onErrorRefresh,
}: {
  allowed: readonly RoutingModeId[];
  onSaved: (nextAllowed: RoutingModeId[]) => void;
  onErrorRefresh?: () => void;
}) {
  const session = useContext(SessionContext);
  if (!session || session.user.role !== 'admin') return null;
  return <AllowedRoutingModesBody allowed={allowed} onSaved={onSaved} onErrorRefresh={onErrorRefresh} />;
}

function AllowedRoutingModesBody({
  allowed,
  onSaved,
  onErrorRefresh,
}: {
  allowed: readonly RoutingModeId[];
  onSaved: (nextAllowed: RoutingModeId[]) => void;
  onErrorRefresh?: () => void;
}) {
  const t = useT();
  const normalized = ROUTING_MODES.filter((m) => allowed.includes(m));
  const [draft, setDraft] = useState<RoutingModeId[]>(normalized);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [confirmImpact, setConfirmImpact] = useState<RoutingPolicyImpact | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [feedback, setFeedback] = useState<{ ok: boolean; key: V2Key } | null>(null);

  const allowedKey = normalized.join(',');
  useEffect(() => {
    setDraft(ROUTING_MODES.filter((m) => allowed.includes(m)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [allowedKey]);

  const dirty = !sameModes(draft, normalized);
  const empty = draft.length === 0;

  const toggle = (mode: RoutingModeId, checked: boolean) => {
    setDraft((prev) => {
      const set = new Set(prev);
      if (checked) set.add(mode);
      else set.delete(mode);
      return ROUTING_MODES.filter((m) => set.has(m));
    });
    setFeedback(null);
  };

  const commit = async () => {
    if (busyRef.current || empty) return;
    busyRef.current = true;
    setBusy(true);
    setFeedback(null);
    try {
      const serverAllowed = await saveAllowedRoutingModes(draft);
      setDraft(serverAllowed);
      onSaved(serverAllowed);
      window.dispatchEvent(new Event('noevia:routing-mode-updated'));
      setFeedback({ ok: true, key: 'settings.routingAllowed.saved' });
    } catch (err) {
      setFeedback({ ok: false, key: routingAllowedErrorKey(err) });
      onErrorRefresh?.();
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const requestSave = () => {
    if (busy || !dirty || empty) return;
    const impact = routingChangeImpact(normalized, draft);
    if (impact !== 'none') {
      setConfirmImpact(impact);
      setDialogOpen(true);
      return;
    }
    void commit();
  };

  const confirmBodyKey: V2Key | null =
    confirmImpact === 'localOffAndCloudOn'
      ? 'settings.routingAllowed.confirmBothBody'
      : confirmImpact === 'localOff'
        ? 'settings.routingAllowed.confirmLocalOffBody'
        : confirmImpact === 'cloudOn'
          ? 'settings.routingAllowed.confirmCloudOnBody'
          : confirmImpact === 'hybridOn'
            ? 'settings.routingAllowed.confirmHybridOnBody'
            : null;

  return (
    <Section title={t('settings.routingAllowed.title')} hint={t('settings.routingAllowed.hint')}>
      <fieldset
        data-admin-routing-allowed=""
        disabled={busy}
        className="flex min-w-0 flex-col gap-2 rounded-lg bg-surface p-3.5"
      >
        <legend className="sr-only">{t('settings.routingAllowed.title')}</legend>

        <div className="flex flex-col divide-y divide-border">
          {ROUTING_MODES.map((mode) => {
            const checked = draft.includes(mode);
            return (
              <label
                key={mode}
                data-routing-allowed-mode={mode}
                className="flex min-h-touch cursor-pointer items-center gap-3 py-2.5 first:pt-0.5 last:pb-0.5"
              >
                <input
                  type="checkbox"
                  checked={checked}
                  disabled={busy}
                  onChange={(e) => toggle(mode, e.target.checked)}
                  className="size-5 shrink-0 accent-brand"
                />
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="text-sm font-medium text-fg">{t(MODE_LABEL[mode])}</span>
                  <span className="break-words text-xs text-fg-subtle">{t(MODE_DESC[mode])}</span>
                </span>
              </label>
            );
          })}
        </div>

        {empty && (
          <p role="alert" className="text-xs text-danger">{t('settings.routingAllowed.needOne')}</p>
        )}

        <div className="flex flex-wrap items-center gap-2 pt-1">
          <Button
            type="button"
            size="sm"
            className="min-h-touch"
            disabled={busy || !dirty || empty}
            data-routing-allowed-save=""
            onClick={requestSave}
          >
            {busy ? t('common.saving') : t('settings.routingAllowed.saveBtn')}
          </Button>
        </div>

        {feedback && (
          <p
            role={feedback.ok ? 'status' : 'alert'}
            data-routing-allowed-feedback=""
            className={cn('break-words text-xs', feedback.ok ? 'text-fg-muted' : 'text-danger')}
          >
            {t(feedback.key)}
          </p>
        )}
      </fieldset>

      <AlertDialog open={dialogOpen && confirmBodyKey !== null} onOpenChange={setDialogOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('settings.routingAllowed.confirmTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{confirmBodyKey ? t(confirmBodyKey) : ''}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel className="min-h-touch">{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={cn(
                confirmImpact === 'localOff' || confirmImpact === 'localOffAndCloudOn'
                  ? buttonVariants({ variant: 'destructive' })
                  : undefined,
                'min-h-touch',
              )}
              onClick={() => { setDialogOpen(false); void commit(); }}
            >
              {t('settings.routingAllowed.confirmAction')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Section>
  );
}
