import { useEffect, useRef, useState, type ReactNode } from 'react';
import { ChevronRight, Lock, Trash2, TriangleAlert } from 'lucide-react';
import { isChatKindRow } from '../../shared/model-kind';
import {
  deleteProvider,
  patchProvider,
  testProvider,
  type ProviderPatch,
  type ProviderStatusEntry,
  type ProviderStatusModel,
} from '../../shared/providers-api';
import type { Provider } from '../../shared/types';
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import { useT, type V2Key } from '../i18n';
import '../i18n/engine';
import { plainError } from '../lib/errors';
import {
  formatProviderVersion,
  isDefaultEnvProvider,
  isExternalManagedProvider,
  isProviderEnabled,
  modelKindBadgeText,
  type ProviderStatusSummary,
} from '../lib/provider-status';
import { cn } from '../lib/utils';
import { EngineHealth } from './EngineHealth';

// The provider detail pane, T3 Code's ProviderInstanceCard anatomy (header with name, version and advisory; Status; Display
// name with accent; Setup with address, Test connection and a write-only key; Models split into chat and helper models;
// Delete for a provider that is not the default). Every field saves when it is committed (blur or Enter); a saved
// change shows an undo notice instead of a Save button. Members see the same pane read-only.

/** The list colours a provider can carry. Stored as the name. Never the status colours (green, amber, red): the row's status dot owns those, and an
 *  accent in them would read as a second status. */
export const PROVIDER_ACCENTS = ['brand', 'ink', 'grey'] as const;
const ACCENT_BG: Record<string, string> = { brand: 'bg-brand', ink: 'bg-fg', grey: 'bg-fg-subtle' };

export function accentDotClass(accent: string | null | undefined): string | null {
  return accent ? ACCENT_BG[accent] ?? null : null;
}

const UNDO_MS = 10_000;

type Undo = { key: V2Key; revert: ProviderPatch | null };

/** A text field that saves on commit: blur or Enter saves a changed, non-empty value; Escape puts the stored value back. */
function CommitField({ value, onCommit, onDraft, label, field, type = 'text', placeholder }: {
  value: string; onCommit: (next: string) => Promise<boolean>; onDraft?: (draft: string) => void; label: string; field: string; type?: 'text' | 'password' | 'url'; placeholder?: string;
}) {
  const [draft, setDraft] = useState(value);
  const busy = useRef(false);
  useEffect(() => { setDraft(value); }, [value]);
  const commit = async () => {
    const next = draft.trim();
    if (busy.current || !next || next === value) { if (!next) setDraft(value); return; }
    busy.current = true;
    const ok = await onCommit(next);
    busy.current = false;
    setDraft(ok && type !== 'password' ? next : value);
  };
  return (
    <Input
      aria-label={label}
      data-provider-field={field}
      type={type}
      value={draft}
      placeholder={placeholder}
      autoComplete={type === 'password' ? 'new-password' : 'off'}
      onChange={(e) => { setDraft(e.target.value); onDraft?.(e.target.value); }}
      onBlur={() => void commit()}
      onKeyDown={(e) => {
        if (e.key === 'Enter') { e.preventDefault(); void commit(); }
        if (e.key === 'Escape') setDraft(value);
      }}
    />
  );
}

function Row({ title, children }: { title: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-xs font-medium text-fg-subtle sm:pt-2">{title}</dt>
      <dd className="flex min-w-0 flex-col gap-1.5">{children}</dd>
    </>
  );
}

function ModelItem({ model }: { model: ProviderStatusModel }) {
  const t = useT();
  return (
    <li data-provider-model={model.id} data-model-failed={model.failed ? 'true' : undefined} className={cn('flex flex-col gap-1 px-3 py-2 text-xs', model.failed && 'bg-danger/10')}>
      <span className="flex items-center justify-between gap-3">
        <span className="min-w-0 truncate font-mono text-fg">{model.id}</span>
        {model.failed
          ? <Badge variant="destructive" className="shrink-0">{t('engine.st.failedLoadTitle')}</Badge>
          : <Badge variant="outline" className="shrink-0">{modelKindBadgeText(model, t)}</Badge>}
      </span>
      {model.failed && <span className="text-danger">{model.failedReason?.trim() || t('engine.st.failedReasonGeneric')}</span>}
    </li>
  );
}

/** Chat models first; helper models (drafters, search index, reranker, decisions) folded away, as on the Models tab. */
export function ProviderModels({ models }: { models: readonly ProviderStatusModel[] }) {
  const t = useT();
  const [showHelpers, setShowHelpers] = useState(false);
  if (models.length === 0) return <p className="text-xs text-fg-subtle">{t('ai.providers.noModels')}</p>;
  const chat = models.filter((m) => isChatKindRow({ name: m.id, kind: m.kind }));
  const helpers = models.filter((m) => !isChatKindRow({ name: m.id, kind: m.kind }));
  return (
    <div className="flex flex-col gap-3" data-provider-models>
      <section aria-labelledby="ai-detail-chat" className="flex flex-col gap-1.5">
        <h5 id="ai-detail-chat" className="flex items-baseline gap-2 text-xs font-medium text-fg">
          {t('engine.grp.chat')}<span className="font-normal tabular-nums text-fg-subtle">{chat.length}</span>
        </h5>
        {chat.length === 0
          ? <p className="text-xs text-fg-subtle">{t('ai.providers.noChatModels')}</p>
          : <ul data-models-group="chat" className="divide-y divide-border rounded-md bg-field">{chat.map((m) => <ModelItem key={m.id} model={m} />)}</ul>}
      </section>
      {helpers.length > 0 && (
        <section aria-labelledby="ai-detail-helpers" className="flex flex-col gap-1.5">
          <h5 id="ai-detail-helpers" className="text-xs font-medium text-fg">
            <button type="button" data-models-helpers-toggle aria-expanded={showHelpers} aria-controls="ai-detail-helpers-list" onClick={() => setShowHelpers(!showHelpers)}
              className="-mx-1 flex items-center gap-1.5 rounded-md px-1 py-0.5 outline-none hover:text-fg focus-visible:ring-2 focus-visible:ring-ring">
              <ChevronRight aria-hidden className={cn('size-3.5 text-fg-subtle transition-transform duration-fast', showHelpers && 'rotate-90')} />
              {t('engine.grp.helpers')}<span className="font-normal tabular-nums text-fg-subtle">{helpers.length}</span>
            </button>
          </h5>
          {showHelpers && <ul id="ai-detail-helpers-list" data-models-group="helpers" className="divide-y divide-border rounded-md bg-field">{helpers.map((m) => <ModelItem key={m.id} model={m} />)}</ul>}
        </section>
      )}
    </div>
  );
}

export function ProviderDetail({ provider, status, summary, driver, machineName, admin, toggling, onToggle, onSaved, onDeleted, icon }: {
  provider: Provider;
  status: ProviderStatusEntry | undefined;
  summary: ProviderStatusSummary;
  driver: { id: string; label: string };
  machineName: string | null;
  admin: boolean;
  toggling: boolean;
  onToggle: (next: boolean) => void;
  onSaved: () => Promise<void>;
  onDeleted: () => Promise<void>;
  icon: ReactNode;
}) {
  const t = useT();
  const [error, setError] = useState<string | null>(null);
  const [undo, setUndo] = useState<Undo | null>(null);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [baseUrlDraft, setBaseUrlDraft] = useState(provider.baseUrl ?? '');
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);

  useEffect(() => { setError(null); setUndo(null); setTestResult(null); setBaseUrlDraft(provider.baseUrl ?? ''); }, [provider.id]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { setBaseUrlDraft(provider.baseUrl ?? ''); }, [provider.baseUrl]);
  useEffect(() => {
    if (!undo) return undefined;
    const id = setTimeout(() => setUndo(null), UNDO_MS);
    return () => clearTimeout(id);
  }, [undo]);

  // The server refuses edits to the default engine row and to sign-in-managed rows; a member sees everything read-only.
  const editable = admin && !isDefaultEnvProvider(provider) && !isExternalManagedProvider(provider);
  const version = formatProviderVersion(status?.version);
  const accentSupported = provider.accentColor !== undefined;

  const save = async (patch: ProviderPatch, revert: ProviderPatch | null, key: V2Key): Promise<boolean> => {
    setError(null);
    try {
      await patchProvider(provider.id, patch);
      setUndo({ key, revert });
      await onSaved();
      return true;
    } catch (err: unknown) {
      setError(plainError(err, t('ai.providers.saveFailed')));
      return false;
    }
  };

  const runUndo = async () => {
    const revert = undo?.revert;
    setUndo(null);
    if (!revert) return;
    try {
      await patchProvider(provider.id, revert);
      await onSaved();
    } catch (err: unknown) {
      setError(plainError(err, t('ai.providers.saveFailed')));
    }
  };

  const runTest = async () => {
    setTesting(true);
    setTestResult(null);
    try {
      const res = await testProvider({ baseUrl: baseUrlDraft.trim(), providerId: provider.id });
      const n = Array.isArray(res.models) ? res.models.length : 0;
      setTestResult({ ok: true, text: n === 1 ? t('ai.providers.testOkOne') : t('ai.providers.testOk', { count: n }) });
    } catch (err: unknown) {
      setTestResult({ ok: false, text: plainError(err, t('ai.providers.testFailed')) });
    } finally {
      setTesting(false);
    }
  };

  const runDelete = async () => {
    setDeleting(true);
    setError(null);
    try {
      await deleteProvider(provider.id);
      setConfirmDelete(false);
      await onDeleted();
    } catch (err: unknown) {
      setError(plainError(err, t('ai.providers.deleteFailed')));
      setConfirmDelete(false);
    } finally {
      setDeleting(false);
    }
  };

  return (
    <div className="flex flex-col gap-5 p-4 sm:p-6">
      <header className="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-4">
        <div className="flex min-w-0 items-center gap-2.5">
          {icon}
          <div className="min-w-0">
            <h3 className="flex min-w-0 items-baseline gap-2 text-base font-medium text-fg">
              <span className="truncate" data-provider-title>{provider.label}</span>
              {version && <code className="shrink-0 text-xs font-normal text-fg-subtle">{version}</code>}
            </h3>
            <p className="text-xs text-fg-subtle">{driver.label}</p>
          </div>
        </div>
        {admin && !isDefaultEnvProvider(provider) && (
          <Button type="button" size="sm" variant="ghost" data-provider-delete aria-label={t('ai.providers.deleteAria', { provider: provider.label })} onClick={() => setConfirmDelete(true)}>
            <Trash2 className="size-3.5" />
            <span>{t('ai.providers.delete')}</span>
          </Button>
        )}
      </header>

      {status?.versionAdvisory?.trim() && (
        <p data-provider-advisory className="flex items-start gap-2 rounded-md bg-warning/10 px-3 py-2 text-xs text-fg">
          <TriangleAlert aria-hidden className="mt-0.5 size-3.5 shrink-0 text-warning" />
          <span>{status.versionAdvisory.trim()}</span>
        </p>
      )}

      {error && <p role="alert" data-provider-error className="text-sm text-danger">{error}</p>}

      <dl className="grid grid-cols-1 gap-3 text-sm sm:grid-cols-label-value sm:gap-x-6 sm:gap-y-4">
        <Row title={t('ai.providers.statusLabel')}>
          <span className="flex items-center gap-2 font-medium text-fg" aria-live="polite">
            {summary.dot && <span aria-hidden data-status-dot={summary.dot} className={cn('size-2 shrink-0 rounded-full', summary.dot === 'error' ? 'bg-danger' : 'bg-warning')} />}
            <span>{t(summary.headlineKey)}</span>
          </span>
          {(summary.detailText || summary.detailKey) && <span className="text-xs text-fg-muted">{summary.detailText ?? t(summary.detailKey!)}</span>}
          {/* S4: the Noevia engine's health (cards, RAM, loaded models, memory budget) lives here, not in a page header (plan §2.4). */}
          {driver.id === 'noevia-engine' && <EngineHealth machineId={provider.machineId ?? null} machineName={machineName} admin={admin} />}
          {!admin && (
            <span data-provider-limited className="flex items-center gap-1.5 text-xs text-fg-muted">
              <Lock aria-hidden className="size-3" />{t('ai.providers.limited')}
            </span>
          )}
        </Row>

        {admin && !isDefaultEnvProvider(provider) && !isExternalManagedProvider(provider) && (
          <Row title={t('ai.providers.enabledLabel')}>
            <Switch
              data-provider-toggle={provider.id}
              checked={isProviderEnabled(provider, status)}
              disabled={toggling}
              aria-label={t('ai.providers.toggleAria', { provider: provider.label })}
              onCheckedChange={onToggle}
            />
          </Row>
        )}

        {machineName && (
          <Row title={t('ai.providers.runsOn')}>
            <span className="text-sm text-fg sm:pt-1.5" data-provider-machine>{machineName}</span>
          </Row>
        )}

        <Row title={t('ai.providers.displayName')}>
          {editable
            ? <CommitField field="label" label={t('ai.providers.displayName')} value={provider.label} onCommit={(next) => save({ label: next }, { label: provider.label }, 'ai.providers.savedName')} />
            : <span className="text-sm text-fg sm:pt-1.5">{provider.label}</span>}
          {editable && accentSupported && (
            <span role="radiogroup" aria-label={t('ai.providers.accent')} className="flex items-center gap-1.5">
              {PROVIDER_ACCENTS.map((a) => (
                <button key={a} type="button" role="radio" data-tap="own" data-provider-accent={a} aria-checked={provider.accentColor === a} aria-label={t('ai.providers.accentOption', { n: String(PROVIDER_ACCENTS.indexOf(a) + 1) })}
                  onClick={() => void save({ accentColor: provider.accentColor === a ? null : a }, { accentColor: provider.accentColor ?? null }, 'ai.providers.savedAccent')}
                  className={cn('size-5 rounded-full outline-none ring-offset-2 ring-offset-surface focus-visible:ring-2 focus-visible:ring-ring', ACCENT_BG[a], provider.accentColor === a && 'ring-2 ring-fg')} />
              ))}
            </span>
          )}
        </Row>

        {/* A member reads which providers exist and how they are, not where they live: addresses stay with administrators, as machine names do. */}
        {admin && <Row title={t('ai.providers.address')}>
          {editable ? (
            <span className="flex flex-wrap items-center gap-2">
              <span className="min-w-0 flex-1 basis-56">
                <CommitField field="baseUrl" type="url" label={t('ai.providers.address')} value={provider.baseUrl ?? ''} onDraft={setBaseUrlDraft} onCommit={(next) => save({ baseUrl: next }, { baseUrl: provider.baseUrl ?? '' }, 'ai.providers.savedAddress')} />
              </span>
              <Button type="button" size="sm" variant="secondary" data-provider-test disabled={testing} aria-busy={testing} onClick={() => void runTest()}>
                {t(testing ? 'ai.providers.testing' : 'ai.providers.test')}
              </Button>
            </span>
          ) : (
            <code className="break-all text-xs text-fg sm:pt-2" data-provider-address>{provider.baseUrl}</code>
          )}
          {testResult && (
            <span role="status" data-provider-test-result={testResult.ok ? 'ok' : 'error'} className={cn('text-xs', testResult.ok ? 'text-fg-muted' : 'text-danger')}>{testResult.text}</span>
          )}
        </Row>}

        {editable && (
          <Row title={t('ai.providers.apiKey')}>
            <CommitField field="apiKey" type="password" label={t('ai.providers.apiKey')} value="" placeholder={provider.apiKeyMasked || t('ai.providers.apiKeyNone')}
              onCommit={(next) => save({ apiKey: next }, null, 'ai.providers.savedKey')} />
            <span className="text-xs text-fg-subtle">{t('ai.providers.apiKeyHint')}</span>
          </Row>
        )}
      </dl>

      <section className="flex flex-col gap-2 border-t border-border pt-4" aria-labelledby="ai-detail-models">
        <h4 id="ai-detail-models" className="flex items-baseline justify-between gap-2 text-xs font-medium text-fg-subtle">
          {t('ai.providers.models')}
          {status && status.models.length > 0 && <span className="tabular-nums">{status.models.length}</span>}
        </h4>
        <ProviderModels models={status?.models ?? []} />
      </section>

      {undo && (
        <div role="status" data-undo-toast className="nv-toast sticky bottom-0 flex items-center justify-between gap-3 rounded-lg bg-popover px-3 py-2 text-sm text-fg shadow-overlay">
          <span>{t(undo.key)}</span>
          {undo.revert && <Button type="button" size="sm" variant="ghost" data-undo onClick={() => void runUndo()}>{t('ai.providers.undo')}</Button>}
        </div>
      )}

      <AlertDialog open={confirmDelete} onOpenChange={(o) => { if (!deleting) setConfirmDelete(o); }}>
        <AlertDialogContent data-provider-delete-dialog>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('ai.providers.deleteTitle', { provider: provider.label })}</AlertDialogTitle>
            <AlertDialogDescription>{t('ai.providers.deleteBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={deleting}>{t('ai.providers.wizard.cancel')}</AlertDialogCancel>
            <AlertDialogAction data-provider-delete-confirm disabled={deleting} onClick={(e) => { e.preventDefault(); void runDelete(); }}>
              {t('ai.providers.delete')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
