import { useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { ArrowDown, ArrowUp, ChevronRight, RotateCcw, TriangleAlert, X } from 'lucide-react';
import {
  SLOT_IDS,
  SLOT_MODEL_KINDS,
  SLOT_RULES,
  fetchSlots,
  fetchSlotsStatus,
  isAdminSlotsView,
  isKnownSlotProblem,
  isSignInRow,
  isSlotsDamaged,
  isSlotsMissing,
  isStaleGeneration,
  resetAllSlots,
  resetSlot,
  saveSlot,
  slotProblemsOf,
  SlotsRequestError,
  type AdminSlotRow,
  type AdminSlotsView,
  type MemberSlotRow,
  type SlotDevice,
  type SlotId,
  type SlotLane,
  type SlotPatch,
  type SlotPolicy,
  type SlotResidency,
  type SlotState,
  type SlotStatusRow,
  type SlotsView,
} from '../../shared/slots-api';
import { fetchProviderStatus, fetchProviders, type ProviderStatusEntry } from '../../shared/providers-api';
import type { Provider } from '../../shared/types';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import { useFeature } from '../data/features';
import { usePolled } from '../data/poll';
import { SessionContext } from '../data/session';
import { useT } from '../i18n';
import '../i18n/engine';
import { plainError } from '../lib/errors';
import { isCloudDriverId } from '../lib/provider-status';
import { cn } from '../lib/utils';

// "Who answers what" (plan 2026-12-03-9slot-autorouter §1, PR3): one row per slot. Administrators pick a provider and a model per slot and tune
// its policy; members see a read-only list. Everything shown about hardware (the placement badge) is the server's own text from
// /slots/status `devices[].label`; model ids are opaque and shown as given.

/** The residency dot reads /slots/status this often while the screen is open and the tab is visible. */
export const SLOT_STATUS_POLL_MS = 10_000;

const SELECT = 'min-h-touch w-full min-w-0 rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand disabled:opacity-60';

const DOT: Record<SlotState, string> = {
  resident: 'bg-success',
  loading: 'bg-warning',
  job_running: 'bg-brand',
  cloud: 'bg-brand',
  idle_unloaded: 'bg-fg-subtle',
  evicted: 'bg-fg-subtle',
  unset: 'bg-fg-subtle/40',
  unavailable: 'bg-danger',
};

/** True when the routes answer for this person, false when they are off (`aiProviders`) or missing (404), null while the first read is out. */
export function useSlotsAvailable(enabled: boolean): boolean | null {
  const [on, setOn] = useState<boolean | null>(null);
  useEffect(() => {
    if (!enabled) { setOn(false); return undefined; }
    setOn(null);
    let live = true;
    fetchSlots().then(() => { if (live) setOn(true); }).catch((err: unknown) => { if (live) setOn(!isSlotsMissing(err)); });
    return () => { live = false; };
  }, [enabled]);
  return on;
}

/** A model the provider's status lists fits a slot by the server's `kind` only (§1.5 `kind_mismatch`, the same exact kinds the server checks), never by its name. */
export function modelFits(slot: SlotId, kind: string): boolean {
  return SLOT_MODEL_KINDS[slot].includes(kind);
}

type Draft = Pick<AdminSlotRow, 'enabled' | 'providerId' | 'modelId'> & { policy: SlotPolicy };

const draftOf = (row: AdminSlotRow): Draft => ({ enabled: row.enabled, providerId: row.providerId, modelId: row.modelId, policy: { ...row.policy, overflowOrder: [...row.policy.overflowOrder] } });

/** Only what changed goes to the server (§1.5: omitted keeps the current value). */
function patchOf(row: AdminSlotRow, draft: Draft): SlotPatch {
  const patch: SlotPatch = {};
  if (draft.enabled !== row.enabled) patch.enabled = draft.enabled;
  if (draft.providerId !== row.providerId) patch.providerId = draft.providerId;
  if (draft.modelId !== row.modelId) patch.modelId = draft.modelId;
  const policy: Partial<SlotPolicy> = {};
  for (const key of Object.keys(draft.policy) as (keyof SlotPolicy)[]) {
    if (JSON.stringify(draft.policy[key]) !== JSON.stringify(row.policy[key])) (policy as Record<string, unknown>)[key] = draft.policy[key];
  }
  if (Object.keys(policy).length) patch.policy = policy;
  return patch;
}

const isDirty = (row: AdminSlotRow, draft: Draft | undefined) => !!draft && Object.keys(patchOf(row, draft)).length > 0;

export function SlotEditor({ admin, pollMs = SLOT_STATUS_POLL_MS }: { admin: boolean; pollMs?: number }) {
  const t = useT();
  const session = useContext(SessionContext);
  const aiProviders = useFeature('aiProviders');
  const enabled = aiProviders.on && !!session;

  const [view, setView] = useState<SlotsView | null>(null);
  const [missing, setMissing] = useState(false);
  const [loadError, setLoadError] = useState('');
  const [damaged, setDamaged] = useState(false);
  const [stale, setStale] = useState(false);
  // The row whose last save the server refused with device_unavailable: it may be saved anyway (?force=1) or moved to another lane. That refusal shows
  // only as the row's placement notice (never also as a row error), so one problem reads as one message.
  const [forceSlot, setForceSlot] = useState<SlotId | null>(null);
  const [drafts, setDrafts] = useState<Partial<Record<SlotId, Draft>>>({});
  const [busySlot, setBusySlot] = useState<SlotId | null>(null);
  const [rowErrors, setRowErrors] = useState<Partial<Record<SlotId, string>>>({});
  const [savedSlot, setSavedSlot] = useState<SlotId | null>(null);
  const [providers, setProviders] = useState<Provider[]>([]);
  const [statusById, setStatusById] = useState<Record<string, ProviderStatusEntry>>({});

  const load = useCallback(() => {
    setLoadError('');
    return fetchSlots()
      .then((v) => { setView(v); setDrafts({}); setStale(false); setRowErrors({}); setForceSlot(null); setDamaged(false); })
      .catch((err: unknown) => {
        if (isSlotsMissing(err)) setMissing(true);
        else if (isSlotsDamaged(err)) setDamaged(true);
        else setLoadError(plainError(err, t('ai.slots.loadFailed')));
      });
  }, [t]);

  useEffect(() => {
    if (!enabled) return undefined;
    let live = true;
    setMissing(false);
    fetchSlots()
      .then((v) => { if (live) setView(v); })
      .catch((err: unknown) => {
        if (!live) return;
        if (isSlotsMissing(err)) setMissing(true);
        else if (isSlotsDamaged(err)) setDamaged(true);
        else setLoadError(plainError(err, t('ai.slots.loadFailed')));
      });
    if (admin) {
      fetchProviders().then((r) => { if (live) setProviders(r.providers ?? []); }).catch(() => undefined);
      fetchProviderStatus().then((r) => {
        if (!live) return;
        const map: Record<string, ProviderStatusEntry> = {};
        for (const entry of r.providers ?? []) map[entry.id] = entry;
        setStatusById(map);
      }).catch(() => undefined);
    }
    return () => { live = false; };
  }, [enabled, admin]); // eslint-disable-line react-hooks/exhaustive-deps

  const status = usePolled(fetchSlotsStatus, pollMs, () => true, { enabled: enabled && !missing && view !== null, keepRetrying: true });

  const stateOf = useMemo(() => {
    const map: Partial<Record<SlotId, SlotStatusRow>> = {};
    for (const row of status.data?.slots ?? []) map[row.slot] = row;
    return map;
  }, [status.data]);
  const devices = status.data?.devices ?? [];

  if (!enabled || missing) return null;

  if (damaged) {
    return (
      <DamagedNotice
        admin={admin}
        onResetAll={async () => {
          // A damaged file takes a confirmed reset of everything whatever the generation; a readable one needs the current one.
          const next = await resetAllSlots(view && isAdminSlotsView(view) ? view.generation : 0);
          setView(next); setDrafts({}); setStale(false); setRowErrors({}); setForceSlot(null); setDamaged(false); setLoadError('');
        }}
      />
    );
  }

  if (!view) {
    return (
      <section data-slots-editor aria-labelledby="slots-heading" className="flex flex-col gap-3">
        <h2 id="slots-heading" className="text-sm font-medium text-fg">{t(admin ? 'ai.slots.title' : 'ai.slots.memberTitle')}</h2>
        {loadError
          ? <p role="alert" className="text-sm text-danger">{loadError}</p>
          : <p className="text-sm text-fg-muted">{t('ai.slots.loading')}</p>}
      </section>
    );
  }

  if (!admin || !isAdminSlotsView(view)) {
    return <MemberList rows={view.slots as MemberSlotRow[]} stateOf={stateOf} />;
  }

  const adminView: AdminSlotsView = view;

  const run = async (slot: SlotId, act: () => Promise<AdminSlotsView>) => {
    setBusySlot(slot);
    setRowErrors((e) => ({ ...e, [slot]: undefined }));
    setForceSlot(null);
    try {
      const next = await act();
      setView(next);
      setDrafts((d) => ({ ...d, [slot]: undefined }));
      setSavedSlot(slot);
    } catch (err: unknown) {
      if (isStaleGeneration(err)) setStale(true);
      else if (isSlotsDamaged(err)) setDamaged(true);
      else if (err instanceof SlotsRequestError && err.code === 'device_unavailable') setForceSlot(slot);
      else setRowErrors((e) => ({ ...e, [slot]: saveErrorText(err) }));
    } finally {
      setBusySlot(null);
    }
  };

  const saveErrorText = (err: unknown): string => {
    const code = err instanceof SlotsRequestError ? err.code : undefined;
    switch (code) {
      case 'unknown_provider': return t('ai.slots.error.unknown_provider');
      case 'provider_disabled': return t('ai.slots.error.provider_disabled');
      case 'model_missing': return t('ai.slots.error.model_missing');
      case 'kind_mismatch': return t('ai.slots.error.kind_mismatch');
      case 'residency_not_allowed': return t('ai.slots.error.residency_not_allowed');
      case 'device_not_allowed': return t('ai.slots.error.device_not_allowed');
      case 'device_conflict': return t('ai.slots.error.device_conflict');
      case 'ttl_range': return t('ai.slots.error.ttl_range');
      case 'threshold_range': return t('ai.slots.error.threshold_range');
      case 'overflow_invalid': return t('ai.slots.error.overflow_invalid');
      case 'delegate_invalid': return t('ai.slots.error.delegate_invalid');
      case 'invalid_body': return t('ai.slots.error.invalid_body');
      case 'slots_damaged': return t('ai.slots.error.slots_damaged');
      default: return plainError(err, t('ai.slots.saveFailed'));
    }
  };

  return (
    <section data-slots-editor aria-labelledby="slots-heading" className="flex flex-col gap-4">
      <header className="flex flex-col gap-1">
        <h2 id="slots-heading" className="text-sm font-medium text-fg">{t('ai.slots.title')}</h2>
        <p className="max-w-prose text-sm text-fg-muted">{t('ai.slots.lede')}</p>
      </header>

      {!adminView.routingActive && (
        <p data-slots-not-routing role="status" className="rounded-lg bg-warning/10 px-3 py-2 text-sm text-fg">
          {t('ai.slots.notRouting')}
        </p>
      )}

      {stale && (
        <div data-slots-stale role="alert" className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-danger/10 px-3 py-2 text-sm text-fg">
          <span className="min-w-0">{t('ai.slots.stale')}</span>
          <Button type="button" size="sm" variant="secondary" data-slots-reload onClick={() => void load()}>{t('ai.slots.reload')}</Button>
        </div>
      )}

      {loadError && <p role="alert" className="text-sm text-danger">{loadError}</p>}

      <ul className="@container flex min-w-0 flex-col gap-3">
        {adminView.slots.map((row) => (
          <AdminRow
            key={row.slot}
            row={row}
            rows={adminView.slots}
            draft={drafts[row.slot] ?? draftOf(row)}
            dirty={isDirty(row, drafts[row.slot])}
            providers={providers}
            statusById={statusById}
            state={stateOf[row.slot]}
            devices={devices}
            busy={busySlot === row.slot}
            locked={stale || busySlot !== null}
            error={rowErrors[row.slot]}
            canForce={forceSlot === row.slot}
            saved={savedSlot === row.slot && !drafts[row.slot]}
            onDraft={(next) => {
              setSavedSlot(null);
              if (forceSlot === row.slot) setForceSlot(null);
              setDrafts((d) => ({ ...d, [row.slot]: next }));
            }}
            onSave={(force) => { const d = drafts[row.slot]; if (d) void run(row.slot, () => saveSlot(row.slot, adminView.generation, patchOf(row, d), { force })); }}
            onReset={() => void run(row.slot, () => resetSlot(row.slot, adminView.generation))}
          />
        ))}
      </ul>
    </section>
  );
}

function ResidencyDot({ state }: { state: SlotStatusRow | undefined }) {
  const t = useT();
  const s = state?.state;
  return (
    <span data-slot-state={s ?? 'unknown'} className="inline-flex items-center gap-1.5 text-xs text-fg-muted">
      <span aria-hidden className={cn('size-2 shrink-0 rounded-full', s ? DOT[s] : 'bg-fg-subtle/40', s === 'loading' && 'motion-safe:animate-pulse')} />
      <span>
        {s ? t(`ai.slots.state.${s}` as const) : t('ai.slots.state.unknown')}
        {state?.busyWith ? ` · ${t('ai.slots.busyWith', { slot: t(`ai.slots.name.${state.busyWith}` as const) })}` : ''}
      </span>
    </span>
  );
}

/** The placement badge: the server's measured text for the lane this slot is on (or pinned to). Nothing when the server names none. */
function placementLabel(lane: SlotLane | 'box' | null | undefined, devices: SlotDevice[]): string | null {
  if (!lane) return null;
  return devices.find((d) => d.lane === lane)?.label ?? null;
}

interface AdminRowProps {
  row: AdminSlotRow;
  rows: AdminSlotRow[];
  draft: Draft;
  dirty: boolean;
  providers: Provider[];
  statusById: Record<string, ProviderStatusEntry>;
  state: SlotStatusRow | undefined;
  devices: SlotDevice[];
  busy: boolean;
  locked: boolean;
  error: string | undefined;
  /** The last save was refused with device_unavailable: the placement notice also offers Save anyway. */
  canForce: boolean;
  saved: boolean;
  onDraft: (d: Draft) => void;
  onSave: (force: boolean) => void;
  onReset: () => void;
}

function AdminRow({ row, rows, draft, dirty, providers, statusById, state, devices, busy, locked, error, canForce, saved, onDraft, onSave, onReset }: AdminRowProps) {
  const t = useT();
  const advancedRef = useRef<HTMLDetailsElement>(null);
  const slot = row.slot;
  const id = `slot-${slot}`;
  const rules = SLOT_RULES[slot];
  const policy = draft.policy;
  const setPolicy = (p: Partial<SlotPolicy>) => onDraft({ ...draft, policy: { ...policy, ...p } });

  const usable = providers.filter((p) => p.enabled !== false && !isSignInRow(p) && (slot !== 'cloud_frontier' || isCloudDriverId(p.driver)));
  const providerLabel = (pid: string) => providers.find((p) => p.id === pid)?.label ?? pid;
  const models = (draft.providerId ? statusById[draft.providerId]?.models ?? [] : []).filter((m) => modelFits(slot, m.kind)).map((m) => m.id);
  const modelOptions = draft.modelId && !models.includes(draft.modelId) ? [draft.modelId, ...models] : models;
  const badge = placementLabel(state?.lane ?? policy.devicePin, devices) ?? (policy.devicePin === 'cloud' ? t('ai.slots.lane.cloud') : null);

  const laneText = (lane: SlotLane) => placementLabel(lane, devices) ?? t(`ai.slots.lane.${lane}` as const);
  const overflowText = (entry: string) =>
    entry.startsWith('cloud:') ? t('ai.slots.overflowCloud', { provider: providerLabel(entry.slice(6)) }) : (SLOT_IDS as readonly string[]).includes(entry) ? t(`ai.slots.name.${entry as SlotId}` as const) : entry;
  const overflowChoices = [
    ...rows.filter((r) => r.slot !== slot && r.policy.residency !== 'job_only').map((r) => r.slot as string),
    ...providers.filter((p) => p.enabled !== false && !isSignInRow(p) && isCloudDriverId(p.driver)).map((p) => `cloud:${p.id}`),
  ].filter((e) => !policy.overflowOrder.includes(e));
  const delegateChoices = rows.filter((r) => r.slot !== slot && r.policy.residency === 'resident').map((r) => r.slot);
  const moveOverflow = (i: number, by: number) => {
    const next = [...policy.overflowOrder];
    const [item] = next.splice(i, 1);
    next.splice(i + by, 0, item!);
    setPolicy({ overflowOrder: next });
  };
  const num = (v: string): number => (v.trim() === '' ? 0 : Number(v));
  const disabled = busy || locked;
  // A placement problem (device_unavailable, from the stored row or from a refused save; device_conflict, another resident slot on the same card)
  // is one notice with its ways out. Only an unavailable placement can be saved anyway: a conflict has to be moved. Other problems keep their own
  // box, and a code this screen has no words for reads as a general line (never the raw code).
  const problems = slotProblemsOf(row);
  const unavailable = canForce || problems.includes('device_unavailable');
  const conflict = problems.includes('device_conflict');
  const placement = [...(unavailable ? ['device_unavailable' as const] : []), ...(conflict ? ['device_conflict' as const] : [])];
  // A provider that is gone or not in this person's view comes back with providerId and modelId null (noevia-rs#902 redaction), so the pickers alone read
  // like a never-configured slot. It is one notice with its way out (pick another provider); it is not repeated in the other-problems box.
  const providerMissing = problems.includes('provider_missing');
  const otherProblems = problems.filter((p) => p !== 'device_unavailable' && p !== 'device_conflict' && p !== 'provider_missing');

  return (
    <li data-slot-row={slot} className="flex min-w-0 flex-col gap-3 rounded-lg bg-surface p-4">
      <div className="flex min-w-0 flex-wrap items-start justify-between gap-x-4 gap-y-2">
        <div className="flex min-w-0 flex-col gap-0.5">
          <h3 className="flex flex-wrap items-baseline gap-x-2 text-sm font-medium text-fg">
            <span>{t(`ai.slots.name.${slot}` as const)}</span>
            {row.source === 'seeded' && <span className="text-xs font-normal text-fg-subtle">{t('ai.slots.source.seeded')}</span>}
          </h3>
          <p className="text-xs text-fg-muted">{t(`ai.slots.help.${slot}` as const)}</p>
        </div>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <ResidencyDot state={state} />
          {badge && <span data-slot-placement className="rounded-full bg-field px-2 py-0.5 text-xs text-fg-muted">{badge}</span>}
        </div>
      </div>

      <div className="grid min-w-0 grid-cols-1 gap-3 @xl:grid-cols-2">
        <div className="flex min-w-0 flex-col gap-1">
          <label htmlFor={`${id}-provider`} className="text-xs font-medium text-fg-subtle">{t('ai.slots.provider')}</label>
          <select id={`${id}-provider`} data-slot-provider={slot} className={SELECT} disabled={disabled} value={draft.providerId ?? ''}
            onChange={(e) => {
              const pid = e.target.value || null;
              const keep = pid && draft.modelId && (statusById[pid]?.models ?? []).some((m) => m.id === draft.modelId);
              onDraft({ ...draft, providerId: pid, modelId: keep ? draft.modelId : null });
            }}>
            <option value="">{t('ai.slots.unset')}</option>
            {draft.providerId && !usable.some((p) => p.id === draft.providerId) && <option value={draft.providerId}>{providerLabel(draft.providerId)}</option>}
            {usable.map((p) => <option key={p.id} value={p.id}>{p.label}</option>)}
          </select>
        </div>
        <div className="flex min-w-0 flex-col gap-1">
          <label htmlFor={`${id}-model`} className="text-xs font-medium text-fg-subtle">{t('ai.slots.model')}</label>
          <select id={`${id}-model`} data-slot-model={slot} className={cn(SELECT, 'font-mono')} disabled={disabled || !draft.providerId} value={draft.modelId ?? ''}
            onChange={(e) => onDraft({ ...draft, modelId: e.target.value || null })}>
            <option value="">{draft.providerId && models.length === 0 ? t('ai.slots.noModels') : t('ai.slots.chooseModel')}</option>
            {modelOptions.map((m) => <option key={m} value={m}>{m}</option>)}
          </select>
          {row.modelId && row.modelId === draft.modelId && row.modelKnown === false && <p className="text-xs text-fg-muted">{t('ai.slots.modelUnknown')}</p>}
        </div>
      </div>

      {providerMissing && (
        <div data-slot-provider-missing={slot} role="status" className="flex min-w-0 flex-col gap-2 rounded-md bg-warning/10 p-2.5 text-sm text-fg">
          <p data-slot-problem="provider_missing" className="flex min-w-0 items-start gap-2">
            <TriangleAlert aria-hidden className="mt-0.5 size-4 shrink-0 text-warning" strokeWidth={2} />
            <span className="min-w-0 break-words">{t('ai.slots.problem.provider_missing')}</span>
          </p>
          <div className="flex flex-wrap items-center gap-2 pl-6">
            <Button type="button" size="sm" variant="secondary" data-slot-choose-provider={slot} disabled={disabled}
              onClick={() => document.getElementById(`${id}-provider`)?.focus()}>
              {t('ai.slots.chooseProvider')}
            </Button>
          </div>
        </div>
      )}

      {placement.length > 0 && (
        <div data-slot-unavailable={unavailable ? slot : undefined} data-slot-conflict={conflict ? slot : undefined} role={canForce ? 'alert' : 'status'}
          className="flex min-w-0 flex-col gap-2 rounded-md bg-warning/10 p-2.5 text-sm text-fg">
          {placement.map((p) => (
            <p key={p} data-slot-problem={p} className="flex min-w-0 items-start gap-2">
              <TriangleAlert aria-hidden className="mt-0.5 size-4 shrink-0 text-warning" strokeWidth={2} />
              <span className="min-w-0 break-words">{t(`ai.slots.problem.${p}` as const)}</span>
            </p>
          ))}
          <div className="flex flex-wrap items-center gap-2 pl-6">
            <Button type="button" size="sm" variant="secondary" data-slot-choose-lane={slot} disabled={disabled}
              onClick={() => {
                if (advancedRef.current) advancedRef.current.open = true;
                document.getElementById(`${id}-pin`)?.focus();
              }}>
              {t('ai.slots.chooseLane')}
            </Button>
            {canForce && (
              <Button type="button" size="sm" data-slot-force={slot} disabled={disabled} aria-busy={busy} onClick={() => onSave(true)}>
                {t('ai.slots.saveAnyway')}
              </Button>
            )}
          </div>
        </div>
      )}

      {otherProblems.length > 0 && (
        <div data-slot-problems className="flex min-w-0 flex-col gap-1 rounded-md bg-warning/10 p-2.5 text-sm text-fg">
          {otherProblems.map((p) => (
            <p key={p} data-slot-problem={p} className="flex min-w-0 items-start gap-2">
              <TriangleAlert aria-hidden className="mt-0.5 size-4 shrink-0 text-warning" strokeWidth={2} />
              <span className="min-w-0 break-words">{isKnownSlotProblem(p) ? t(`ai.slots.problem.${p}` as const) : t('ai.slots.problem.unknown')}</span>
            </p>
          ))}
          <p className="text-xs text-fg-muted">{t('ai.slots.problemsNote')}</p>
        </div>
      )}

      <details ref={advancedRef} data-slot-advanced className="group min-w-0">
        <summary className="flex w-fit cursor-pointer list-none items-center gap-1 rounded-md text-xs font-medium text-fg-muted outline-none hover:text-fg focus-visible:ring-2 focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
          <ChevronRight aria-hidden className="size-3.5 transition-transform duration-fast group-open:rotate-90" strokeWidth={2} />
          {t('ai.slots.advanced')}
        </summary>
        <div className="mt-3 grid min-w-0 grid-cols-1 gap-3 @xl:grid-cols-2">
          <div className="flex items-center justify-between gap-3 @xl:col-span-2">
            <label htmlFor={`${id}-enabled`} className="text-sm text-fg">{t('ai.slots.enabled')}</label>
            <Switch id={`${id}-enabled`} data-slot-enabled={slot} checked={draft.enabled} disabled={disabled} onCheckedChange={(v) => onDraft({ ...draft, enabled: v })} />
          </div>
          <Field id={`${id}-residency`} label={t('ai.slots.residency')}>
            <select id={`${id}-residency`} data-slot-residency={slot} className={SELECT} disabled={disabled || rules.residency.length < 2} value={policy.residency}
              onChange={(e) => setPolicy({ residency: e.target.value as SlotResidency })}>
              {rules.residency.map((r) => <option key={r} value={r}>{t(`ai.slots.residency.${r}` as const)}</option>)}
            </select>
          </Field>
          <Field id={`${id}-pin`} label={t('ai.slots.devicePin')}>
            <select id={`${id}-pin`} data-slot-pin={slot} className={SELECT} disabled={disabled} value={policy.devicePin}
              onChange={(e) => setPolicy({ devicePin: e.target.value as SlotLane })}>
              {rules.devicePin.map((l) => <option key={l} value={l}>{laneText(l)}</option>)}
            </select>
          </Field>
          <Field id={`${id}-complexity`} label={t('ai.slots.minComplexity')}>
            <Input id={`${id}-complexity`} type="number" inputMode="numeric" min={0} max={100} disabled={disabled} value={policy.minComplexityThreshold}
              onChange={(e) => setPolicy({ minComplexityThreshold: num(e.target.value) })} />
          </Field>
          <Field id={`${id}-tokens`} label={t('ai.slots.minPromptTokens')}>
            <Input id={`${id}-tokens`} type="number" inputMode="numeric" min={0} max={1_000_000} disabled={disabled} value={policy.minPromptTokens}
              onChange={(e) => setPolicy({ minPromptTokens: num(e.target.value) })} />
          </Field>
          <Field id={`${id}-ttl`} label={t('ai.slots.idleTtl')} hint={policy.residency === 'resident' ? t('ai.slots.idleTtlResident') : undefined}>
            <Input id={`${id}-ttl`} data-slot-ttl={slot} type="number" inputMode="numeric" min={60} max={86_400} disabled={disabled || policy.residency === 'resident'} value={policy.idleTtlSeconds ?? ''}
              onChange={(e) => setPolicy({ idleTtlSeconds: e.target.value.trim() === '' ? null : Number(e.target.value) })} />
          </Field>
          <Field id={`${id}-swap`} label={t('ai.slots.maxSwapWait')}>
            <Input id={`${id}-swap`} type="number" inputMode="numeric" min={0} max={120_000} step={1000} disabled={disabled} value={policy.maxSwapWaitMs}
              onChange={(e) => setPolicy({ maxSwapWaitMs: num(e.target.value) })} />
          </Field>

          <div className="flex min-w-0 flex-col gap-1 @xl:col-span-2">
            <span id={`${id}-overflow`} className="text-xs font-medium text-fg-subtle">{t('ai.slots.overflow')}</span>
            {policy.overflowOrder.length === 0
              ? <p className="text-xs text-fg-muted">{t('ai.slots.overflowNone')}</p>
              : (
                <ol aria-labelledby={`${id}-overflow`} data-slot-overflow={slot} className="flex min-w-0 flex-col divide-y divide-border rounded-md bg-field">
                  {policy.overflowOrder.map((entry, i) => (
                    <li key={entry} className="flex min-w-0 items-center gap-2 px-3 py-1.5 text-sm">
                      <span className="w-4 shrink-0 text-xs tabular-nums text-fg-subtle">{i + 1}</span>
                      <span className="min-w-0 flex-1 truncate text-fg">{overflowText(entry)}</span>
                      <Button type="button" size="icon-sm" variant="ghost" disabled={disabled || i === 0} aria-label={t('ai.slots.moveUp', { name: overflowText(entry) })} onClick={() => moveOverflow(i, -1)}><ArrowUp /></Button>
                      <Button type="button" size="icon-sm" variant="ghost" disabled={disabled || i === policy.overflowOrder.length - 1} aria-label={t('ai.slots.moveDown', { name: overflowText(entry) })} onClick={() => moveOverflow(i, 1)}><ArrowDown /></Button>
                      <Button type="button" size="icon-sm" variant="ghost" disabled={disabled} aria-label={t('ai.slots.removeOverflow', { name: overflowText(entry) })} onClick={() => setPolicy({ overflowOrder: policy.overflowOrder.filter((e) => e !== entry) })}><X /></Button>
                    </li>
                  ))}
                </ol>
              )}
            {policy.overflowOrder.length < 4 && overflowChoices.length > 0 && (
              <select aria-label={t('ai.slots.overflowAdd')} data-slot-overflow-add={slot} className={SELECT} disabled={disabled} value=""
                onChange={(e) => { if (e.target.value) setPolicy({ overflowOrder: [...policy.overflowOrder, e.target.value] }); }}>
                <option value="">{t('ai.slots.overflowAdd')}</option>
                {overflowChoices.map((c) => <option key={c} value={c}>{overflowText(c)}</option>)}
              </select>
            )}
          </div>

          {rules.delegate && (
            <Field id={`${id}-delegate`} label={t('ai.slots.delegate')}>
              <select id={`${id}-delegate`} data-slot-delegate={slot} className={SELECT} disabled={disabled} value={policy.plannerDelegateSlot ?? ''}
                onChange={(e) => setPolicy({ plannerDelegateSlot: (e.target.value || null) as SlotId | null })}>
                <option value="">{t('ai.slots.delegateNone')}</option>
                {delegateChoices.map((s) => <option key={s} value={s}>{t(`ai.slots.name.${s}` as const)}</option>)}
              </select>
            </Field>
          )}
          <div className="flex items-center justify-between gap-3 @xl:col-span-2">
            <label htmlFor={`${id}-override`} className="text-sm text-fg">{t('ai.slots.userOverride')}</label>
            <Switch id={`${id}-override`} checked={policy.allowUserOverride} disabled={disabled} onCheckedChange={(v) => setPolicy({ allowUserOverride: v })} />
          </div>
        </div>
      </details>

      {error && <p role="alert" data-slot-error={slot} className="text-sm text-danger">{error}</p>}

      {(dirty || row.source === 'stored' || saved) && (
        <div className="flex flex-wrap items-center justify-end gap-2">
          {saved && <span role="status" className="text-xs text-fg-muted">{t('ai.slots.saved')}</span>}
          {dirty && <span className="text-xs text-fg-muted">{t('ai.slots.unsaved')}</span>}
          {row.source === 'stored' && (
            <Button type="button" size="sm" variant="ghost" data-slot-reset={slot} disabled={disabled} aria-label={t('ai.slots.resetAria', { slot: t(`ai.slots.name.${slot}` as const) })} onClick={onReset}>
              <RotateCcw className="size-3.5" />
              <span>{t('ai.slots.reset')}</span>
            </Button>
          )}
          {dirty && (
            <Button type="button" size="sm" data-slot-save={slot} disabled={disabled} aria-busy={busy} onClick={() => onSave(false)}>
              {t(busy ? 'ai.slots.saving' : 'ai.slots.save')}
            </Button>
          )}
        </div>
      )}
    </li>
  );
}

function Field({ id, label, hint, children }: { id: string; label: string; hint?: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <label htmlFor={id} className="text-xs font-medium text-fg-subtle">{label}</label>
      {children}
      {hint && <p className="text-xs text-fg-muted">{hint}</p>}
    </div>
  );
}

/** Members: who answers each kind of work, read only (§1.4 member body). */
function MemberList({ rows, stateOf }: { rows: MemberSlotRow[]; stateOf: Partial<Record<SlotId, SlotStatusRow>> }) {
  const t = useT();
  return (
    <section data-slots-member aria-labelledby="slots-member-heading" className="flex flex-col gap-3">
      <header className="flex flex-col gap-1">
        <h2 id="slots-member-heading" className="text-sm font-medium text-fg">{t('ai.slots.memberTitle')}</h2>
        <p className="max-w-prose text-sm text-fg-muted">{t('ai.slots.memberLede')}</p>
      </header>
      <ul className="flex flex-col divide-y divide-border rounded-lg bg-surface">
        {rows.map((row) => (
          <li key={row.slot} data-slot-member-row={row.slot} className="flex min-w-0 flex-wrap items-start justify-between gap-x-4 gap-y-1 px-4 py-3">
            <div className="flex min-w-0 flex-col gap-0.5">
              <span className="text-sm font-medium text-fg">{t(`ai.slots.name.${row.slot}` as const)}</span>
              <span className="text-xs text-fg-muted">{t(`ai.slots.help.${row.slot}` as const)}</span>
            </div>
            <div className="flex min-w-0 flex-col items-end gap-0.5 text-right max-md:items-start max-md:text-left">
              <MemberAnswer row={row} />
              {row.enabled && row.modelId && <code className="max-w-full truncate text-xs text-fg-muted">{row.modelId}</code>}
              <span className="flex items-center gap-2 text-xs text-fg-subtle">
                <span>{t(`ai.slots.residency.${row.residency}` as const)}</span>
                {row.enabled && <ResidencyDot state={stateOf[row.slot]} />}
              </span>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}

/** Who answers a member's row. The server sends `answeredBy: null`, even when the slot is on, when its provider is not in this person's view
 *  (another administrator's own provider, or a deleted one). */
function MemberAnswer({ row }: { row: MemberSlotRow }) {
  const t = useT();
  if (!row.enabled) return <span className="text-sm text-fg-muted">{t('ai.slots.unset')}</span>;
  const by = row.answeredBy;
  if (!by) return <span data-slot-answer="unavailable" className="text-sm text-fg-muted">{t('ai.slots.answeredUnavailable')}</span>;
  return (
    <span data-slot-answer={by.kind} className="text-sm text-fg">
      {by.kind === 'cloud' ? t('ai.slots.answeredCloud', { label: by.label }) : t('ai.slots.answeredLocal', { label: by.label })}
    </span>
  );
}

/** The stored slots cannot be read (500 `slots_damaged`). Nothing else can be saved; an administrator can put every slot back to its default. */
function DamagedNotice({ admin, onResetAll }: { admin: boolean; onResetAll: () => Promise<void> }) {
  const t = useT();
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const reset = async () => {
    setBusy(true);
    setError('');
    try {
      await onResetAll();
    } catch (err: unknown) {
      setError(plainError(err, t('ai.slots.saveFailed')));
      setBusy(false);
    }
  };
  return (
    <section data-slots-editor aria-labelledby="slots-heading" className="flex flex-col gap-3">
      <h2 id="slots-heading" className="text-sm font-medium text-fg">{t(admin ? 'ai.slots.title' : 'ai.slots.memberTitle')}</h2>
      <div data-slots-damaged className="flex min-w-0 flex-col gap-3 rounded-lg bg-danger/10 px-3 py-2.5 text-sm text-fg">
        <p role="alert" className="flex min-w-0 items-start gap-2">
          <TriangleAlert aria-hidden className="mt-0.5 size-4 shrink-0 text-danger" strokeWidth={2} />
          <span className="min-w-0 break-words">{t(admin ? 'ai.slots.error.slots_damaged' : 'ai.slots.damagedMember')}</span>
        </p>
        {admin && (confirming
          ? (
            <div className="flex flex-wrap items-center gap-2">
              <span className="min-w-0">{t('ai.slots.resetAllConfirm')}</span>
              <Button type="button" size="sm" variant="destructive" data-slots-reset-all-confirm disabled={busy} aria-busy={busy} onClick={() => void reset()}>{t('ai.slots.resetAll')}</Button>
              <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => setConfirming(false)}>{t('ai.slots.cancel')}</Button>
            </div>
          )
          : (
            <div>
              <Button type="button" size="sm" variant="secondary" data-slots-reset-all onClick={() => setConfirming(true)}>
                <RotateCcw className="size-3.5" />
                <span>{t('ai.slots.resetAll')}</span>
              </Button>
            </div>
          ))}
        {error && <p role="alert" className="text-sm text-danger">{error}</p>}
      </div>
    </section>
  );
}
