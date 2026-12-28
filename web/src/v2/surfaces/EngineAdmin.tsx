import { useCallback, useEffect, useRef, useState } from 'react';
import { Button, buttonVariants } from '../components/ui/button';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { isPending, isResident, isSleeping } from '../../shared/model-residency';
import { isSystemModel } from '../../shared/model-system';
import { bytesToModelSizeGB, formatModelSizeGB } from '../../shared/model-size';
import { notifyModelsChanged } from '../../shared/models-changed';
import type { InstalledModel } from '../../shared/types';
import {
  ModelOpError, deleteKind, deleteModel, fetchBudget, fetchIdle, fetchModelFiles, fileForModel, loadOrUnload, pruneMissing,
  reloadPresets, roleLabel, rolesHeldBy, saveBudget, saveIdle, serviceIsReleasing, whileServiceHolds, type BudgetInfo, type DeleteKind, type IdleInfo, type ModelFile,
} from '../data/engine-admin';
import { plainError } from '../lib/errors';
import { activeLocale, t, tPlural, useT } from '../i18n';
import { formatCount, formatList } from '../i18n/format';
import '../i18n/engine';
import '../i18n/common';

// F3 Load and unload, F4 Delete and clean up missing files, F10 memory budget, idle unload and reload of model settings.
// Administrator-only: the Engine surface mounts these only for an administrator, and the server refuses everyone else. Every
// destructive step is confirmed with what it does and that it cannot be undone. Server words are never shown: a refusal the
// server labels with a stable code reads as a fixed sentence below, everything else goes through plainError's fallback.

export type Notice = { ok: boolean; text: string };
type DeleteHow = 'cache' | 'file' | 'notFound' | 'unknown' | 'checking' | 'byNameOnly' | 'other';

/** A refusal in plain words: the codes classic words, then plainError's fixed fallback. */
export function modelErrorText(e: unknown, fallback: string, name: string): string {
  const err = e as Partial<ModelOpError> | null;
  // The person chose "Unload anyway" and the server still refused: word it as a refused forced unload (codes of noevia-rs load_model.rs:
  // 403 `admin_required` when the server has no gate admin token, 409 `model_in_use` when the gate still refuses), never as "try again when idle".
  if (err?.forced && err.code === 'admin_required') return t('engine.err.forceNotAllowed', { name });
  if (err?.forced && err.code === 'model_in_use') return t('engine.err.forceRefused', { name });
  if (err?.code === 'model_in_use') return t('engine.err.inUse', { name });
  if (err?.code && ['inference_queue_timeout', 'inference_queue_full', 'gate_busy', 'engine_busy', 'automated_load_denied'].includes(err.code)) return t('engine.err.busy');
  if (err?.code === 'engine_unavailable') return t('engine.err.unavailable');
  if (err?.code === 'engine_switch_stuck') return t('engine.err.switching');
  if (err?.errorId === 'modelInUse') return t('engine.err.modelInUse');
  return plainError(e, fallback);
}

const gbText = (g: number | null | undefined) => formatModelSizeGB(g, activeLocale());

/** After a delete or clean-up the row (or button) that opened the dialog may be gone: focus goes to the page's result notice, else the
 *  model list's first heading, never to the document body. */
export function focusResult(): void {
  const el = document.getElementById('v2-engine-notice') ?? document.getElementById('v2-models-loaded');
  el?.focus();
}

// ---------- One model: Load, Unload, Delete ----------

export function ModelAdminControls({ model, onChanged, onNotice }: { model: InstalledModel; onChanged: () => void; onNotice: (n: Notice) => void }) {
  const t = useT();
  const [busy, setBusy] = useState<'' | 'load' | 'unload'>('');
  const busyNow = useRef(false);
  const [inUse, setInUse] = useState<{ canForce: boolean } | null>(null);
  const [error, setError] = useState('');
  const [deleting, setDeleting] = useState(false);
  const system = isSystemModel(model.name);
  const missing = model.missingFile === true;
  const protectedModel = !system && model.sidecarProtected === true;
  // The system decision model and the models a live service runs are run by their own services: the engine's Load and Unload would duplicate or break them.
  const engineControls = !system && !protectedModel && !missing && !model.servedElsewhere && !isPending(model);
  const resident = isResident(model);
  const verb = resident ? 'unload' : 'load';

  // Model changed under the card (a different one is picked): nothing from the last one stays on screen.
  useEffect(() => { setInUse(null); setError(''); }, [model.name]);

  const run = async (v: 'load' | 'unload', force = false) => {
    if (busyNow.current) return;
    busyNow.current = true; setBusy(v); setError('');
    try {
      const r = await loadOrUnload(v, model.name, force);
      if (r.kind === 'in-use') { setInUse({ canForce: r.canForce }); return; }
      setInUse(null);
      onNotice({ ok: true, text: v === 'load' ? t('engine.ctl.loading', { name: model.name }) : t('engine.ctl.unloaded', { name: model.name }) });
      notifyModelsChanged(); onChanged();
    } catch (e) {
      setError(modelErrorText(e, v === 'load' ? t('engine.ctl.loadFailed', { name: model.name }) : t('engine.ctl.unloadFailed', { name: model.name }), model.name));
    } finally { busyNow.current = false; setBusy(''); }
  };

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap gap-2">
        {engineControls && (
          <Button variant="outline" disabled={!!busy} aria-label={t(resident ? 'engine.ctl.unloadName' : 'engine.ctl.loadName', { name: model.name })} onClick={() => void run(verb)}>
            {busy ? t('engine.ctl.working') : resident ? t('engine.ctl.unload') : t('engine.ctl.load')}
          </Button>
        )}
        <Button variant="outline" className="text-danger hover:bg-hover bg-danger/10" disabled={!!busy} aria-label={t('engine.ctl.deleteName', { name: model.name })} onClick={() => setDeleting(true)}>{t('engine.ctl.delete')}</Button>
      </div>
      {isSleeping(model) && <p className="text-xs text-fg-subtle">{t('engine.ctl.asleep')}</p>}
      {system && <p className="text-xs text-fg-subtle">{t('engine.ctl.system')}</p>}
      {protectedModel && <p className="text-xs text-fg-subtle">{t('engine.ctl.protected')}</p>}
      {missing && <p className="text-xs text-fg-muted">{t('engine.nf.rowNote')}</p>}
      {inUse && (
        <div role="group" aria-label={t('engine.ctl.busyAria', { name: model.name })} className="flex flex-col gap-2 rounded-lg p-3 bg-warning/10">
          <p role="status" className="text-xs text-fg-muted">{inUse.canForce ? t('engine.ctl.busyForce', { name: model.name }) : t('engine.ctl.busyNoForce', { name: model.name })}</p>
          <div className="flex flex-wrap gap-2">
            {inUse.canForce && <Button variant="destructive" disabled={!!busy} onClick={() => void run('unload', true)}>{busy ? t('engine.ctl.working') : t('engine.ctl.unloadAnyway')}</Button>}
            <Button variant="ghost" disabled={!!busy} onClick={() => setInUse(null)}>{inUse.canForce ? t('engine.ctl.keepLoaded') : t('engine.ctl.close')}</Button>
          </div>
        </div>
      )}
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      {deleting && (
        <DeleteModelDialog
          model={model}
          system={system}
          onClose={() => setDeleting(false)}
          onDone={(n) => { setDeleting(false); onNotice(n); notifyModelsChanged(); onChanged(); }}
        />
      )}
    </div>
  );
}

function DeleteModelDialog({ model, system, onClose, onDone }: { model: InstalledModel; system: boolean; onClose: () => void; onDone: (n: Notice) => void }) {
  const t = useT();
  const [kind, setKind] = useState<DeleteKind>(() => deleteKind(model, system));
  const [scan, setScan] = useState<{ state: 'loading' } | { state: 'ready'; file: ModelFile | undefined } | { state: 'failed' }>({ state: 'loading' });
  const [removeSettings, setRemoveSettings] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  // The chat and vision roles this model holds (they are cleared with it), the service that may still hold it, and the wait for it to let go.
  const [held, setHeld] = useState<{ state: 'loading' } | { state: 'ready'; roles: string[] } | { state: 'failed' }>({ state: 'loading' });
  const [releasing, setReleasing] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const live = useRef(true);
  const finished = useRef(false);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);
  // The folder scan names the file (and its saved settings). Every confirm that promises a deletion from disk (normal, system, and a
  // service letting go) waits for it, so its words match what the server will do; only a missing file's list entry needs none.
  useEffect(() => {
    if (kind === 'missing') return;
    let on = true;
    setScan({ state: 'loading' });
    fetchModelFiles().then((files) => { if (on) setScan({ state: 'ready', file: fileForModel(files, model.name) }); }).catch(() => { if (on) setScan({ state: 'failed' }); });
    return () => { on = false; };
  }, [kind, model.name]);

  useEffect(() => {
    if (kind === 'inuse') return;
    let on = true;
    rolesHeldBy(model.name).then((roles) => { if (on) setHeld({ state: 'ready', roles }); }).catch(() => { if (on) setHeld({ state: 'failed' }); });
    return () => { on = false; };
  }, [kind, model.name]);
  // A model a live service is named for may only be held for a few seconds: when no service names it any more, Delete waits and retries.
  useEffect(() => {
    if (kind !== 'inuse') { setReleasing(false); return; }
    let on = true;
    void serviceIsReleasing(model.name).then((r) => { if (on) setReleasing(r); });
    return () => { on = false; };
  }, [kind, model.name]);

  const file = scan.state === 'ready' ? scan.file : undefined;
  const freed = (file ? gbText(bytesToModelSizeGB(file.bytes)) : null) ?? gbText(model.sizeGB);
  const checking = (kind !== 'missing' && scan.state === 'loading') || (kind !== 'inuse' && held.state === 'loading');
  const roles = held.state === 'ready' ? held.roles : [];
  // A folder-configured model is deleted file by file, so its saved settings are a separate choice; any other is deleted by name and the server removes both.
  const folderModel = model.canDelete === false || model.source === 'preset';
  const folderPath = !!file && folderModel;
  // What Delete really does on the server (noevia-rs delete_model.rs and the engine's DELETE /models): a folder model's file goes through
  // the model manager's file delete, which needs the folder scan to name the file; a downloaded (cache) model's files go through the
  // engine; a folder model whose file the scan does not name cannot be deleted from here at all (the engine refuses non-cache models).
  // A service letting go of a model is deleted the normal way, so the same holds. The system model is deleted by name only (with its own
  // confirmation), so a folder system model's file would not be removed: the confirm says so and offers no Delete.
  const how: DeleteHow = kind === 'missing' ? 'other'
    : !folderModel ? 'cache'
    : kind === 'system' ? 'byNameOnly'
    : scan.state === 'loading' ? 'checking'
    : scan.state === 'failed' ? 'unknown'
    : folderPath ? 'file' : 'notFound';

  const confirm = async () => {
    const asked: DeleteKind = kind;
    if ((asked === 'inuse' && !releasing) || busy || how === 'notFound' || how === 'unknown' || how === 'byNameOnly') return;
    setBusy(true); setError('');
    // Both the first try and a retry go the way a normal delete does.
    const attempt = () => deleteModel(model, asked === 'inuse' ? 'normal' : asked, file, removeSettings);
    const keepWaiting = (tried: number) => whileServiceHolds(attempt, () => !live.current, () => { if (live.current) setWaiting(true); }, tried);
    try {
      let out;
      try { out = asked === 'inuse' ? await keepWaiting(0) : await attempt(); } catch (e) {
        // The server still holds the model for a service. If no service names it any more it lets go in a few seconds: wait and try again.
        if (asked !== 'inuse' && (e as { errorId?: string })?.errorId === 'modelInUse' && await serviceIsReleasing(model.name)) out = await keepWaiting(1);
        else throw e;
      }
      const cleared = out.rolesCleared?.length ? ` ${t.plural('engine.del.cleared', out.rolesCleared.length, { roles: formatList(out.rolesCleared.map(roleLabel)) })}` : '';
      finished.current = true;
      onDone({ ok: true, text: `${asked === 'missing' ? t('engine.del2.removedListOnly', { name: model.name }) : t('engine.del.done', { name: model.name })}${out.settingsCleanupFailed ? ` ${t('engine.del.settingsFailed')}` : ''}${cleared}` });
    } catch (e) {
      const id = (e as { errorId?: string })?.errorId;
      // A refusal that changes what the confirm should say moves to that confirm, as in classic.
      if (id === 'modelInUse') { setKind('inuse'); return; }
      if (id === 'systemModel' && asked !== 'system') { setKind('system'); return; }
      if (live.current) setError(modelErrorText(e, t('engine.del.failed', { name: model.name }), model.name));
    } finally { if (live.current) { setBusy(false); setWaiting(false); } }
  };

  const sizeName = freed ? t('engine.del2.titleSized', { name: model.name, size: freed }) : t('engine.del.title', { name: model.name });
  const title = kind === 'missing' ? t('engine.del.removeTitle', { name: model.name }) : kind === 'inuse' && !releasing ? t('engine.del.inUseTitle', { name: model.name }) : sizeName;
  const what = file ? (file.projector ? t('engine.del.whatFileVision', { file: file.name }) : t('engine.del.whatFile', { file: file.name })) : t('engine.del2.whatDownloaded');
  const canConfirm = (kind !== 'inuse' || releasing) && how !== 'notFound' && how !== 'unknown' && how !== 'byNameOnly';
  // What happens to the file, in the same words for every confirm that deletes one.
  const fileSentence = how === 'file' || how === 'cache' ? (freed ? t('engine.del2.normalFreed', { what, size: freed, name: model.name }) : t('engine.del2.normal', { what, name: model.name }))
    : how === 'checking' ? t('engine.del2.checking') : how === 'notFound' ? t('engine.del2.notFound', { name: model.name }) : how === 'unknown' ? t('engine.del2.unknown') : how === 'byNameOnly' ? t('engine.del3.systemFolder', { name: model.name }) : '';
  return (
    <AlertDialog open onOpenChange={(o) => { if (!o && (!busy || waiting)) onClose(); }}>
      <AlertDialogContent onCloseAutoFocus={(e) => { if (finished.current) { e.preventDefault(); focusResult(); } }}>
        <AlertDialogHeader>
          <AlertDialogTitle className="break-words">{title}</AlertDialogTitle>
          <AlertDialogDescription>
            {kind === 'missing' && t('engine.del2.missing', { name: model.name })}
            {kind === 'system' && `${t('engine.del3.systemWhy')} ${fileSentence}`}
            {kind === 'inuse' && !releasing && t('engine.del.inUse')}
            {kind === 'inuse' && releasing && `${t('engine.del3.releasingWait')} ${fileSentence}`}
            {kind === 'normal' && fileSentence}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {(kind === 'normal' || (kind === 'inuse' && releasing)) && file && folderPath && file.sections.length > 0 && (
          <label className="flex min-w-0 items-start gap-2 text-xs text-fg-muted">
            <input type="checkbox" className="mt-0.5 shrink-0" checked={removeSettings} disabled={busy} onChange={(e) => setRemoveSettings(e.target.checked)} />
            <span className="min-w-0 break-words">{t('engine.del.alsoSettings', { sections: file.sections.join(', ') })}</span>
          </label>
        )}
        {kind !== 'inuse' && roles.length > 0 && (
          <p role="note" className="rounded-md px-3 py-2 text-sm text-warning bg-warning/10">
            {t.plural('engine.del.roles', roles.length, { name: model.name, roles: formatList(roles) })}
          </p>
        )}
        {kind !== 'inuse' && held.state === 'failed' && <p className="text-xs text-fg-subtle">{t('engine.del.rolesUnknown', { name: model.name })}</p>}
        {waiting && <p role="status" className="text-sm text-fg-muted">{t('engine.del.waiting')}</p>}
        {error && <p role="alert" className="text-xs text-danger">{error}</p>}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={busy && !waiting}>{(kind === 'inuse' && !releasing) || !canConfirm ? t('engine.ctl.close') : waiting ? t('engine.del.stopWaiting') : t('engine.del.keepIt')}</AlertDialogCancel>
          {canConfirm && (
            <AlertDialogAction
              className={buttonVariants({ variant: 'destructive' })}
              disabled={busy || checking}
              onClick={(e) => { e.preventDefault(); void confirm(); }}
            >
              {busy ? t('engine.del.deleting') : kind === 'missing' ? t('engine.del.removeFromList') : t('engine.del.forGood')}
            </AlertDialogAction>
          )}
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

// ---------- Entries whose file the app cannot find ----------

/** Removes the list entries (and saved settings) of models whose file the app cannot find. Names every entry it removes and says that no
 *  file is touched: a file the app cannot see may still be on disk, in a folder it does not scan. The server refuses when the model folder
 *  looks unavailable. Administrators only (the parent decides). */
export function CleanUpMissing({ models, onChanged, onNotice }: { models: InstalledModel[]; onChanged: () => void; onNotice: (n: Notice) => void }) {
  const t = useT();
  const leftover = models.filter((x) => x.missingFile === true);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const finished = useRef(false);
  if (leftover.length === 0) return null;
  const run = async () => {
    setBusy(true); setError('');
    try {
      const r = await pruneMissing();
      finished.current = true;
      setOpen(false);
      if (r.removed.length) {
        onNotice({ ok: true, text: `${t.plural('engine.nf.removed', r.removed.length)}${r.kept.length ? ` ${t.plural('engine.clean.kept', r.kept.length)}` : ''}` });
        notifyModelsChanged(); onChanged();
      } else onNotice({ ok: false, text: t('engine.clean.nothing') });
    } catch (e) {
      setError((e as { code?: string })?.code === 'scanUntrusted' ? t('engine.clean.untrusted') : plainError(e, t('engine.clean.failed')));
    } finally { setBusy(false); }
  };
  return (
    <div className="flex min-w-0 flex-col gap-2">
      <Button size="sm" variant="ghost" className="self-start text-fg-muted" onClick={() => { setError(''); setOpen(true); }}>{t.plural('engine.nf.button', leftover.length)}</Button>
      {error && !open && <span role="alert" className="text-xs text-danger">{error}</span>}
      <AlertDialog open={open} onOpenChange={(o) => { if (!busy) { finished.current = false; setOpen(o); } }}>
        <AlertDialogContent onCloseAutoFocus={(e) => { if (finished.current) { finished.current = false; e.preventDefault(); focusResult(); } }}>
          <AlertDialogHeader>
            <AlertDialogTitle>{t.plural('engine.nf.title', leftover.length)}</AlertDialogTitle>
            <AlertDialogDescription className="break-words">{t('engine.nf.body')}</AlertDialogDescription>
          </AlertDialogHeader>
          <ul aria-label={t('engine.nf.listAria')} className="max-h-48 overflow-y-auto rounded-md bg-surface px-3 py-2 font-mono text-xs text-fg-muted">
            {leftover.map((m) => <li key={m.name} className="break-all py-0.5">{m.name}</li>)}
          </ul>
          {error && <p role="alert" className="text-xs text-danger">{error}</p>}
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>{t('engine.clean.keepThem')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} disabled={busy} onClick={(e) => { e.preventDefault(); void run(); }}>{busy ? t('engine.clean.removing') : t('engine.nf.confirm')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

// ---------- Memory budget, idle unload, reload settings ----------

const IDLE_CHOICES = [300, 600, 900, 1800, 3600, 7200, 14400, 28800, 43200, 86400, 0];
const idleLabel = (seconds: number): string => (seconds === 0 ? t('common.never')
  : seconds % 3600 === 0 ? tPlural('engine.idle.hours', seconds / 3600)
  : tPlural('engine.idle.minutes', Math.round(seconds / 60)));
const gib = (n: number) => `${formatCount(n, undefined, 1)} GiB`;
const validBudget = (raw: string, info: BudgetInfo) => {
  const v = Number(raw.replace(',', '.'));
  return raw.trim() !== '' && Number.isFinite(v) && v >= info.minGib && v <= info.maxGib && Math.round(v * 10) / 10 === v ? v : null;
};

/** Reading and writing one of these controls: a failed read keeps a sentence and Try again; a hidden control (404 or 403) shows nothing. */
function useControl<V>(read: () => Promise<V | null>, failed: string) {
  const [info, setInfo] = useState<V | null>(null);
  const [hidden, setHidden] = useState(false);
  const [error, setError] = useState('');
  const asked = useRef(0);
  const load = useCallback(() => {
    const mine = ++asked.current;
    read().then((v) => { if (mine !== asked.current) return; if (v === null) setHidden(true); else { setInfo(v); setError(''); } })
      .catch(() => { if (mine === asked.current) setError(failed); });
  }, [read, failed]);
  useEffect(() => { load(); return () => { asked.current += 1; }; }, [load]);
  return { info, hidden, error, load };
}

function BudgetSection() {
  const t = useT();
  const { info, hidden, error: loadError, load } = useControl<BudgetInfo>(fetchBudget, t('engine.bud.loadFailed'));
  const [draft, setDraft] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [saved, setSaved] = useState('');
  useEffect(() => { if (info) setDraft(String(info.budgetGib)); }, [info]);
  if (hidden) return null;
  const value = info ? validBudget(draft, info) : null;
  const problem = info && value === null ? t('engine.bud.problem', { min: gib(info.minGib), max: gib(info.maxGib) }) : '';
  const save = async () => {
    if (!info || value === null || busy) return;
    setBusy(true); setError(''); setSaved('');
    try { await saveBudget(value); setSaved(t('engine.bud.saved', { value: gib(value) })); load(); }
    catch (e) {
      const err = e as ModelOpError & { min?: number; max?: number };
      setError(err.errorId === 'invalidBudget' ? t('engine.bud.invalid', { min: gib(err.min ?? info.minGib), max: gib(err.max ?? info.maxGib) }) : t('engine.bud.notSaved'));
    } finally { setBusy(false); }
  };
  return (
    <section aria-labelledby="v2-budget-title" className="flex flex-col gap-2 rounded-lg bg-surface p-3">
      <h3 id="v2-budget-title" className="text-sm font-medium text-fg">{t('engine.bud.title')}</h3>
      <p className="text-xs text-fg-subtle">{t('engine.bud.intro')}</p>
      {!info && !loadError && <p role="status" className="text-xs text-fg-subtle">Loading…</p>}
      {loadError && (
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{loadError}</p>
          <Button size="sm" variant="outline" onClick={load}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {info && (
        <>
          <p className="text-sm text-fg">{t('engine.bud.now', { value: '{value}' }).split('{value}').flatMap((piece, i) => (i === 0 ? [piece] : [<strong key="v" className="font-medium">{gib(info.budgetGib)}</strong>, piece]))} <span className="text-xs text-fg-subtle">({info.source === 'admin' ? t('engine.bud.srcAdmin', { value: gib(info.defaultGib) }) : t('engine.bud.srcInstalled')})</span></p>
          {info.limited && <p className="text-xs text-warning">{t('engine.bud.limited')}</p>}
          <div className="flex flex-wrap items-end gap-2">
            <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
              {t('engine.bud.newLabel')}
              <Input type="number" inputMode="decimal" min={info.minGib} max={info.maxGib} step={0.1} value={draft} disabled={busy} className="w-32" aria-invalid={problem ? true : undefined} aria-describedby={problem ? 'v2-budget-problem' : undefined} onChange={(e) => { setDraft(e.target.value); setSaved(''); }} />
            </label>
            <Button disabled={busy || value === null || draft === String(info.budgetGib)} onClick={() => void save()}>{busy ? t('common.saving') : t('engine.bud.save')}</Button>
          </div>
          <p className="text-xs text-fg-subtle">{t('engine.bud.allowed', { min: gib(info.minGib), max: gib(info.maxGib) })}</p>
          <p id="v2-budget-problem" aria-live="polite" className={problem ? 'text-xs text-danger' : 'sr-only'}>{problem}</p>
        </>
      )}
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      {saved && <p role="status" className="text-xs text-fg-muted">{saved}</p>}
    </section>
  );
}

type Reloader = {
  busy: boolean; loaded: string[] | null; message: Notice | null;
  run: (unload: boolean) => Promise<void>; askUnload: () => void; confirming: boolean; closeConfirm: () => void;
};

/** One shared "make the engine read its settings again" path, for the Reload button and for "Apply now" after an idle change. */
function useReloader(onApplied: () => void): Reloader {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [loaded, setLoaded] = useState<string[] | null>(null);
  const [message, setMessage] = useState<Notice | null>(null);
  const [confirming, setConfirming] = useState(false);
  const busyNow = useRef(false);
  const run = async (unload: boolean) => {
    if (busyNow.current) return;
    busyNow.current = true; setBusy(true); setMessage(null);
    try {
      const r = await reloadPresets(unload);
      if (r.kind === 'loaded') { setLoaded(r.loaded); setMessage({ ok: true, text: t.plural('engine.rel.loaded', r.loaded.length, { names: formatList(r.loaded) }) }); return; }
      setLoaded(null);
      setMessage({ ok: true, text: unload && r.unloaded.length ? t.plural('engine.rel.unloaded', r.unloaded.length, { names: formatList(r.unloaded) }) : t('engine.rel.applied') });
      notifyModelsChanged(); onApplied();
    } catch (e) { setMessage({ ok: false, text: plainError(e, t('engine.rel.failed')) }); }
    finally { busyNow.current = false; setBusy(false); setConfirming(false); }
  };
  return { busy, loaded, message, run, askUnload: () => setConfirming(true), confirming, closeConfirm: () => setConfirming(false) };
}

function IdleSection({ reloader }: { reloader: Reloader }) {
  const t = useT();
  const { info, hidden, error: loadError, load } = useControl<IdleInfo>(fetchIdle, t('engine.idle.loadFailed'));
  const [draft, setDraft] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [status, setStatus] = useState('');
  const [savedHere, setSavedHere] = useState(false);
  useEffect(() => { if (info) setDraft(info.seconds); }, [info]);
  if (hidden) return null;
  const choices = info && !IDLE_CHOICES.includes(info.seconds) ? [...IDLE_CHOICES.slice(0, -1), info.seconds].sort((a, b) => a - b).concat(0) : IDLE_CHOICES;
  const send = async (seconds: number | null) => {
    setBusy(true); setError(''); setStatus('');
    try {
      const r = await saveIdle(seconds);
      if (r.applyFailed) setError(t('engine.idle.applyFailed'));
      else if (r.applied) setStatus(t('engine.idle.savedApplied'));
      else setStatus(t('engine.idle.savedLater'));
      setSavedHere(seconds !== null);
      load();
    } catch (e) {
      const id = (e as ModelOpError).errorId;
      setError(id === 'idleUnloadInvalid' ? t('engine.idle.invalid') : id === 'idleUnloadBusy' ? t('engine.idle.busy') : t('engine.idle.notSaved'));
    } finally { setBusy(false); }
  };
  const pending = !!info && info.applied === false && draft === info.seconds && (info.source === 'setting' || savedHere);
  const source = !info ? '' : info.source === 'setting' ? t('engine.idle.srcSetting', { value: idleLabel(info.fallbackSeconds ?? info.defaultSeconds) }) : info.source === 'env' ? t('engine.idle.srcEnv') : t('engine.idle.srcDefault');
  return (
    <section aria-labelledby="v2-idle-title" className="flex flex-col gap-2 rounded-lg bg-surface p-3">
      <h3 id="v2-idle-title" className="text-sm font-medium text-fg">{t('engine.idle.title')}</h3>
      <p className="text-xs text-fg-subtle">{t('engine.idle.intro')}</p>
      {!info && !loadError && <p role="status" className="text-xs text-fg-subtle">Loading…</p>}
      {loadError && (
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{loadError}</p>
          <Button size="sm" variant="outline" onClick={load}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {info && draft !== null && (
        <>
          <p className="text-sm text-fg">{t('engine.bud.now', { value: '{value}' }).split('{value}').flatMap((piece, i) => (i === 0 ? [piece] : [<strong key="v" className="font-medium">{info.seconds === 0 ? t('engine.idle.neverNow') : t('engine.idle.afterNow', { time: idleLabel(info.seconds) })}</strong>, piece]))}</p>
          <p className="text-xs text-fg-subtle">{source}</p>
          <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
            {t('engine.idle.after')}
            <select
              value={String(draft)}
              disabled={busy}
              onChange={(e) => { setDraft(Number(e.target.value)); setStatus(''); }}
              className="min-h-touch w-full max-w-xs rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand"
            >
              {choices.map((s) => <option key={s} value={String(s)}>{idleLabel(s)}{s === info.defaultSeconds ? ` ${t('engine.idle.default')}` : ''}</option>)}
            </select>
          </label>
          {draft === 0 && <p role="note" className="text-xs text-warning">{t('engine.idle.neverWarn')}</p>}
          {pending && <p className="text-xs text-warning">{t('engine.idle.pending')}</p>}
          <div className="flex flex-wrap gap-2">
            <Button disabled={busy || draft === info.seconds} onClick={() => void send(draft)}>{busy ? t('common.saving') : t('engine.idle.save')}</Button>
            {info.source === 'setting' && <Button variant="ghost" disabled={busy} onClick={() => void send(null)}>{t('engine.idle.back')}</Button>}
            {pending && <Button variant="outline" disabled={busy || reloader.busy} onClick={reloader.askUnload}>{t('engine.idle.applyNow')}</Button>}
          </div>
        </>
      )}
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      {status && !pending && <p role="status" className="text-xs text-fg-muted">{status}</p>}
    </section>
  );
}

/** The three controls in one block under the model list. Administrators only (the parent decides). */
export function MemoryAndIdle({ onChanged }: { onChanged: () => void }) {
  const t = useT();
  const reloader = useReloader(onChanged);
  return (
    <section aria-label={t('engine.mem.aria')} className="mt-6 flex flex-col gap-3">
      <div>
        <h2 className="text-sm font-medium text-fg">{t('engine.mem.aria')}</h2>
        <p className="text-xs text-fg-subtle">{t('engine.mem.note')}</p>
      </div>
      <BudgetSection />
      <IdleSection reloader={reloader} />
      <section aria-labelledby="v2-reload-title" className="flex flex-col gap-2 rounded-lg bg-surface p-3">
        <h3 id="v2-reload-title" className="text-sm font-medium text-fg">{t('engine.rel.title')}</h3>
        <p className="text-xs text-fg-subtle">{t('engine.rel.intro')}</p>
        <div className="flex flex-wrap gap-2">
          <Button variant="outline" disabled={reloader.busy} onClick={() => void reloader.run(false)}>{reloader.busy ? t('engine.rel.reloading') : t('engine.rel.reload')}</Button>
          {reloader.loaded && <Button variant="outline" className="text-danger hover:bg-hover bg-danger/10" disabled={reloader.busy} onClick={reloader.askUnload}>{t('engine.rel.unloadApply')}</Button>}
        </div>
        {reloader.message && <p role={reloader.message.ok ? 'status' : 'alert'} className={reloader.message.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>{reloader.message.text}</p>}
      </section>
      <AlertDialog open={reloader.confirming} onOpenChange={(o) => { if (!o && !reloader.busy) reloader.closeConfirm(); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('engine.rel.confirmTitle')}</AlertDialogTitle>
            <AlertDialogDescription>
              {t('engine.rel.confirmBody')}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={reloader.busy}>{t('engine.rel.notNow')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} disabled={reloader.busy} onClick={(e) => { e.preventDefault(); void reloader.run(true); }}>{reloader.busy ? t('engine.rel.applying') : t('engine.rel.unloadAndApply')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
