import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle, Check, Copy, Eye, EyeOff, History, Lock, RotateCcw, ScrollText, ShieldCheck,
} from 'lucide-react';
import { Button, buttonVariants } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import { useSession } from '../data/session';
import {
  ConstitutionApiError,
  fetchConstitution,
  fetchConstitutionHistory,
  fetchConstitutionVersion,
  rollbackConstitution,
  saveConstitution,
  type ConstitutionActive,
  type ConstitutionHistoryResponse,
  type ConstitutionVersionDetail,
  type ConstitutionVersionSummary,
} from '../data/constitution-api';
import { fetchInstructions, saveInstructions, type AccountInstructions } from '../data/account-data';
import {
  CONSTITUTION_MAX_BYTES,
  CONSTITUTION_SUMMARY_MAX_CHARS,
  computeLineDiff,
  formatBytesCompact,
  isConstitutionDirty,
  nextVersionSeq,
  shortHash,
  validateConstitutionDraft,
  type LineDiffResult,
} from '../lib/constitution-model';
import { openSettingsPage } from './settings-nav';
import '../i18n/common';
import '../i18n/settings';
import { useT } from '../i18n';
import { formatDateTime } from '../i18n/format';

// Settings > Constitution: two-tier Core Constitution management.
// Tier 1 uses the PR #3864 routes plus GET /api/admin/constitution/versions/{seq}.
// Non-admins receive a clear read-only Tier 1 view and trigger zero /api/admin/constitution/* requests.
// Tier 2 reuses the user's own GET/PUT /api/account/instructions record (strictly additive under Tier 1).

function DiffBlock({ diff, truncatedLabel, emptyLabel }: { diff: LineDiffResult; truncatedLabel: string; emptyLabel: string }) {
  if (diff.lines.length === 0 || (diff.added === 0 && diff.removed === 0)) {
    return <p className="rounded-lg bg-field px-3 py-4 text-center text-xs text-fg-muted">{emptyLabel}</p>;
  }
  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2 font-mono text-xs">
        <span className="rounded-full bg-success/10 px-2.5 py-0.5 font-medium text-success">+{diff.added}</span>
        <span className="rounded-full bg-danger/10 px-2.5 py-0.5 font-medium text-danger">-{diff.removed}</span>
      </div>
      {diff.truncated && (
        <p className="rounded-md bg-warning/10 px-3 py-1.5 text-xs text-warning">{truncatedLabel}</p>
      )}
      <pre
        data-constitution-diff=""
        className="max-h-96 overflow-auto rounded-lg border border-border bg-field py-2 font-mono text-xs leading-snug"
      >
        {diff.lines.map((line, idx) => (
          <div
            key={idx}
            className={cn(
              'flex whitespace-pre-wrap break-words px-3 py-0.5',
              line.kind === 'add' && 'bg-success/10 text-success',
              line.kind === 'del' && 'bg-danger/10 text-danger',
              line.kind === 'same' && 'text-fg-muted',
            )}
          >
            <span aria-hidden className="w-4 shrink-0 select-none opacity-75">
              {line.kind === 'add' ? '+' : line.kind === 'del' ? '-' : ' '}
            </span>
            <span className="min-w-0 flex-1">{line.text || ' '}</span>
          </div>
        ))}
      </pre>
    </div>
  );
}

function CopyHashButton({ sha256 }: { sha256: string }) {
  const t = useT();
  const [copied, setCopied] = useState(false);

  const onCopy = async () => {
    try {
      await navigator.clipboard.writeText(sha256);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      setCopied(false);
    }
  };

  return (
    <button
      type="button"
      data-constitution-copy-hash=""
      aria-label={copied ? t('settings.constitution.copiedHash') : t('settings.constitution.copyHash')}
      title={copied ? t('settings.constitution.copiedHash') : sha256}
      onClick={onCopy}
      className="inline-flex min-h-touch items-center gap-1.5 rounded-md bg-field px-2.5 font-mono text-xs text-fg transition-colors duration-fast hover:bg-hover focus-visible:ring-2 focus-visible:ring-brand sm:min-h-7 sm:px-2"
    >
      <span>{shortHash(sha256)}</span>
      {copied ? <Check aria-hidden className="size-3.5 text-success" strokeWidth={2} /> : <Copy aria-hidden className="size-3.5 text-fg-subtle" strokeWidth={1.75} />}
    </button>
  );
}

export function ConstitutionPane() {
  const t = useT();
  const { user } = useSession();
  const sessionIsAdmin = user.role === 'admin';

  // Tier 1 state
  const [active, setActive] = useState<ConstitutionActive | null>(null);
  const [serverReadOnly, setServerReadOnly] = useState(!sessionIsAdmin);
  const [tier1Loading, setTier1Loading] = useState(true);
  const [tier1Error, setTier1Error] = useState<{ message: string; hashMismatch: boolean } | null>(null);

  // Admin editor state
  const [draftContent, setDraftContent] = useState('');
  const [draftSummary, setDraftSummary] = useState('');
  const [editorMode, setEditorMode] = useState<'edit' | 'diff'>('edit');
  const [saving, setSaving] = useState(false);
  const [saveConfirmOpen, setSaveConfirmOpen] = useState(false);
  const [saveConflict, setSaveConflict] = useState<{ serverSeq: number | null } | null>(null);
  const [tier1Notice, setTier1Notice] = useState<{ ok: boolean; text: string } | null>(null);

  // Admin history state
  const [history, setHistory] = useState<ConstitutionHistoryResponse | null>(null);
  const [historyError, setHistoryError] = useState('');
  const [historyLoading, setHistoryLoading] = useState(false);
  const [inspectedSeq, setInspectedSeq] = useState<number | null>(null);
  const [inspectedDetail, setInspectedDetail] = useState<ConstitutionVersionDetail | null>(null);
  const [inspectedLoading, setInspectedLoading] = useState(false);
  const [inspectedError, setInspectedError] = useState('');
  const [inspectMode, setInspectMode] = useState<'content' | 'diff'>('content');
  const [rollbackTarget, setRollbackTarget] = useState<ConstitutionVersionSummary | null>(null);
  const [rollingBack, setRollingBack] = useState(false);

  // Tier 2 state (personal additive instructions)
  const [instructions, setInstructions] = useState<AccountInstructions | null>(null);
  const [tier2Text, setTier2Text] = useState('');
  const [tier2Lang, setTier2Lang] = useState('');
  const [tier2Loading, setTier2Loading] = useState(true);
  const [tier2Error, setTier2Error] = useState('');
  const [tier2Saving, setTier2Saving] = useState(false);
  const [tier2Notice, setTier2Notice] = useState<{ ok: boolean; text: string } | null>(null);

  const loadToken = useRef(0);
  const inspectToken = useRef(0);
  const noticeRef = useRef<HTMLDivElement | null>(null);
  const canEdit = sessionIsAdmin && !serverReadOnly && !tier1Error && !(tier1Loading && !active);

  const loadHistory = useCallback(async (token?: number) => {
    if (!sessionIsAdmin) return;
    const expectedToken = token ?? loadToken.current;
    setHistoryLoading(true);
    try {
      const h = await fetchConstitutionHistory();
      if (expectedToken !== loadToken.current) return;
      setHistory(h);
      setHistoryError('');
    } catch (e) {
      if (expectedToken !== loadToken.current) return;
      setHistoryError(plainError(e, t('settings.constitution.historyLoadFailed')));
    } finally {
      if (expectedToken === loadToken.current) setHistoryLoading(false);
    }
  }, [sessionIsAdmin, t]);

  const loadTier1 = useCallback(async (resetDraft = true) => {
    const token = ++loadToken.current;
    setTier1Loading(true);
    if (sessionIsAdmin) setHistoryLoading(true);
    setTier1Error(null);
    setSaveConflict(null);
    try {
      const res = await fetchConstitution();
      if (token !== loadToken.current) return;
      setActive(res.active);
      setServerReadOnly(Boolean(res.readOnly));
      if (resetDraft) {
        setDraftContent(res.active?.content ?? '');
        setDraftSummary('');
        setEditorMode('edit');
      }
      if (sessionIsAdmin && !res.readOnly) {
        await loadHistory(token);
      } else {
        setHistoryLoading(false);
      }
    } catch (e) {
      if (token !== loadToken.current) return;
      const hashMismatch = e instanceof ConstitutionApiError && e.code === 'HASH_MISMATCH';
      setTier1Error({
        hashMismatch,
        message: hashMismatch
          ? t('settings.constitution.hashMismatch')
          : plainError(e, t('settings.constitution.loadFailed')),
      });
      setActive(null);
      setHistory(null);
      setHistoryError('');
      setHistoryLoading(false);
      inspectToken.current += 1;
      setInspectedSeq(null);
      setInspectedDetail(null);
      setInspectedError('');
      setInspectedLoading(false);
    } finally {
      if (token === loadToken.current) setTier1Loading(false);
    }
  }, [loadHistory, sessionIsAdmin, t]);

  useEffect(() => {
    if (tier1Notice && noticeRef.current) {
      noticeRef.current.scrollIntoView?.({ behavior: 'smooth', block: 'nearest' });
    }
  }, [tier1Notice]);

  const loadTier2 = useCallback(async () => {
    setTier2Loading(true);
    try {
      const data = await fetchInstructions();
      setInstructions(data);
      setTier2Text(data.text);
      setTier2Lang(data.language);
      setTier2Error('');
    } catch (e) {
      setTier2Error(plainError(e, t('settings.constitution.tier2LoadFailed')));
    } finally {
      setTier2Loading(false);
    }
  }, [t]);

  useEffect(() => {
    void loadTier1(true);
    void loadTier2();
    return () => {
      loadToken.current += 1;
      inspectToken.current += 1;
    };
  }, [loadTier1, loadTier2]);

  const validation = useMemo(
    () => validateConstitutionDraft(draftContent, draftSummary),
    [draftContent, draftSummary],
  );
  const dirty = isConstitutionDirty(active?.content ?? null, draftContent);
  const draftDiff = useMemo(
    () => (editorMode === 'diff' || saveConfirmOpen ? computeLineDiff(active?.content ?? '', draftContent) : null),
    [active?.content, draftContent, editorMode, saveConfirmOpen],
  );
  const targetSeq = useMemo(
    () => nextVersionSeq(active?.seq ?? null, history?.versions ?? []),
    [active?.seq, history?.versions],
  );

  const inspectVersion = async (seq: number) => {
    const token = ++inspectToken.current;
    if (inspectedSeq === seq) {
      setInspectedSeq(null);
      setInspectedDetail(null);
      setInspectedError('');
      setInspectedLoading(false);
      return;
    }
    setInspectedSeq(seq);
    setInspectedDetail(null);
    setInspectedError('');
    setInspectMode('content');
    setInspectedLoading(true);
    try {
      const detail = await fetchConstitutionVersion(seq);
      if (token !== inspectToken.current) return;
      setInspectedDetail(detail);
    } catch (e) {
      if (token !== inspectToken.current) return;
      const mismatch = e instanceof ConstitutionApiError && e.code === 'HASH_MISMATCH';
      setInspectedError(
        mismatch
          ? t('settings.constitution.versionHashMismatch', { seq })
          : plainError(e, t('settings.constitution.versionLoadFailed')),
      );
    } finally {
      if (token === inspectToken.current) setInspectedLoading(false);
    }
  };

  const inspectedDiff = useMemo(() => {
    if (!inspectedDetail || inspectMode !== 'diff') return null;
    return computeLineDiff(inspectedDetail.content, active?.content ?? '');
  }, [active?.content, inspectedDetail, inspectMode]);

  const confirmSave = async () => {
    if (!canEdit || !validation.ok || saving) return;
    const expectedActiveSeq = active?.seq ?? null;
    setSaving(true);
    setSaveConfirmOpen(false);
    setSaveConflict(null);
    setTier1Notice(null);
    try {
      const saved = await saveConstitution(draftContent, validation.trimmedSummary, expectedActiveSeq);
      setTier1Notice({
        ok: true,
        text: t('settings.constitution.savedBanner', { seq: saved.seq, hash: shortHash(saved.sha256) }),
      });
      inspectToken.current += 1;
      setInspectedSeq(null);
      setInspectedDetail(null);
      setInspectedError('');
      setInspectedLoading(false);
      await loadTier1(true);
    } catch (e) {
      if (e instanceof ConstitutionApiError && e.status === 409) {
        setSaveConflict({ serverSeq: e.activeSeq ?? null });
        return;
      }
      setTier1Notice({
        ok: false,
        text: plainError(e, t('settings.constitution.saveFailed')),
      });
    } finally {
      setSaving(false);
    }
  };

  const confirmRollback = async () => {
    if (!canEdit || !rollbackTarget || rollingBack) return;
    const seq = rollbackTarget.seq;
    setRollingBack(true);
    setRollbackTarget(null);
    setTier1Notice(null);
    try {
      const res = await rollbackConstitution(seq);
      setTier1Notice({
        ok: true,
        text: t('settings.constitution.rolledBackBanner', { seq: res.seq, hash: shortHash(res.sha256) }),
      });
      inspectToken.current += 1;
      setInspectedSeq(null);
      setInspectedDetail(null);
      setInspectedError('');
      setInspectedLoading(false);
      await loadTier1(true);
    } catch (e) {
      const mismatch = e instanceof ConstitutionApiError && e.code === 'HASH_MISMATCH';
      setTier1Notice({
        ok: false,
        text: mismatch
          ? t('settings.constitution.versionHashMismatch', { seq })
          : plainError(e, t('settings.constitution.rollbackFailed')),
      });
    } finally {
      setRollingBack(false);
    }
  };

  const tier2Dirty = instructions !== null
    && (tier2Text.trim() !== instructions.text || tier2Lang.trim() !== instructions.language);
  const tier2Max = instructions?.maxChars ?? 4000;
  const tier2Over = tier2Text.length > tier2Max;

  const saveTier2 = async () => {
    if (!instructions || tier2Saving || tier2Over) return;
    setTier2Saving(true);
    setTier2Notice(null);
    try {
      const next = await saveInstructions({
        text: tier2Text,
        style: instructions.style,
        advanced: instructions.advanced,
        language: tier2Lang,
      });
      setInstructions(next);
      setTier2Text(next.text);
      setTier2Lang(next.language);
      setTier2Notice({ ok: true, text: t('settings.constitution.tier2Saved') });
    } catch (e) {
      setTier2Notice({ ok: false, text: plainError(e, t('settings.constitution.tier2SaveFailed')) });
    } finally {
      setTier2Saving(false);
    }
  };

  const sortedVersions = useMemo(
    () => [...(history?.versions ?? [])].sort((a, b) => b.seq - a.seq),
    [history?.versions],
  );
  const sortedEvents = useMemo(
    () => [...(history?.events ?? [])].sort((a, b) => b.at - a.at),
    [history?.events],
  );

  return (
    <div data-constitution-pane="" className="flex flex-col gap-6 pb-2 max-sm:pb-8">
      {/* Intro & two-tier status strip */}
      <section className="flex flex-col gap-3 rounded-xl border border-border bg-surface p-4 sm:p-5">
        <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
          <div className="flex min-w-0 flex-col gap-1 sm:max-w-lg">
            <div className="flex flex-wrap items-center gap-2">
              <ScrollText aria-hidden className="size-4 shrink-0 text-brand" strokeWidth={1.8} />
              <h2 className="text-sm font-semibold text-fg">{t('settings.constitution.introTitle')}</h2>
            </div>
            <p className="text-xs leading-relaxed text-fg-muted">{t('settings.constitution.introBody')}</p>
          </div>
          <div className="flex shrink-0 flex-wrap items-center gap-2">
            {!tier1Error && !(tier1Loading && !active) && (canEdit ? (
              <span
                data-constitution-role-badge="admin"
                className="inline-flex items-center gap-1.5 rounded-full bg-brand/10 px-2.5 py-1 text-xs font-medium text-brand"
              >
                <ShieldCheck aria-hidden className="size-3.5" strokeWidth={2} />
                {t('settings.constitution.badgeAdmin')}
              </span>
            ) : (
              <span
                data-constitution-role-badge="readonly"
                className="inline-flex items-center gap-1.5 rounded-full bg-field px-2.5 py-1 text-xs font-medium text-fg-muted"
              >
                <Lock aria-hidden className="size-3.5" strokeWidth={2} />
                {t('settings.constitution.badgeReadOnly')}
              </span>
            ))}
            {active ? (
              <span
                data-constitution-active-version=""
                className="inline-flex items-center gap-1.5 rounded-full bg-success/10 px-2.5 py-1 font-mono text-xs font-medium text-success"
              >
                {t('settings.constitution.versionPill', { seq: active.seq, hash: shortHash(active.sha256, 8) })}
              </span>
            ) : !tier1Loading && !tier1Error ? (
              <span className="inline-flex items-center rounded-full bg-field px-2.5 py-1 text-xs text-fg-muted">
                {t('settings.constitution.notSetBadge')}
              </span>
            ) : null}
          </div>
        </div>

        <p
          data-constitution-injection-note=""
          className="flex items-start gap-2 rounded-lg bg-warning/10 px-3 py-2 text-xs leading-relaxed text-warning"
        >
          <AlertTriangle aria-hidden className="mt-0.5 size-3.5 shrink-0" strokeWidth={2} />
          <span>{t('settings.constitution.injectionNote')}</span>
        </p>
      </section>

      {/* Tier 1 status / error banners */}
      {tier1Notice && (
        <div
          ref={noticeRef}
          role="status"
          data-constitution-notice=""
          className={cn(
            'flex flex-wrap items-center justify-between gap-2 rounded-lg px-3.5 py-2.5 text-sm',
            tier1Notice.ok ? 'bg-success/10 text-success' : 'bg-danger/10 text-danger',
          )}
        >
          <span className="flex min-w-0 items-center gap-2">
            {tier1Notice.ok ? <Check aria-hidden className="size-4 shrink-0" strokeWidth={2} /> : <AlertTriangle aria-hidden className="size-4 shrink-0" strokeWidth={2} />}
            <span className="break-words">{tier1Notice.text}</span>
          </span>
          <button
            type="button"
            onClick={() => setTier1Notice(null)}
            className="min-h-touch rounded-md px-2 text-xs underline-offset-2 hover:underline sm:min-h-7"
          >
            {t('common.dismiss')}
          </button>
        </div>
      )}

      {saveConflict && !tier1Error && (
        <div
          role="alert"
          data-constitution-conflict=""
          className="flex flex-col gap-3 rounded-xl bg-warning/10 p-4 text-sm text-warning"
        >
          <div className="flex items-start gap-2.5">
            <AlertTriangle aria-hidden className="mt-0.5 size-4 shrink-0" strokeWidth={2} />
            <div className="flex min-w-0 flex-col gap-1">
              <p className="font-medium">{t('settings.constitution.conflictTitle')}</p>
              <p className="text-xs leading-relaxed opacity-90">
                {saveConflict.serverSeq !== null
                  ? t('settings.constitution.conflictBodyWithSeq', { seq: saveConflict.serverSeq })
                  : t('settings.constitution.conflictBodyUnknown')}
              </p>
            </div>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              variant="secondary"
              size="sm"
              data-constitution-conflict-compare=""
              disabled={tier1Loading || saving}
              className="max-sm:min-h-touch"
              onClick={() => void loadTier1(false)}
            >
              {t('settings.constitution.conflictCompare')}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              data-constitution-conflict-reload=""
              disabled={tier1Loading || saving}
              className="max-sm:min-h-touch"
              onClick={() => void loadTier1(true)}
            >
              <RotateCcw aria-hidden className="size-3.5" strokeWidth={1.75} />
              {t('settings.constitution.conflictReload')}
            </Button>
          </div>
        </div>
      )}

      {tier1Error && (
        <div
          role="alert"
          data-constitution-error=""
          className="flex flex-col gap-3 rounded-xl border border-danger/30 bg-danger/10 p-4 text-sm text-danger"
        >
          <div className="flex items-start gap-2.5">
            <AlertTriangle aria-hidden className="mt-0.5 size-4 shrink-0" strokeWidth={2} />
            <div className="flex min-w-0 flex-col gap-1">
              <p className="font-medium">
                {tier1Error.hashMismatch ? t('settings.constitution.hashMismatchTitle') : t('settings.constitution.loadFailedTitle')}
              </p>
              <p className="text-xs leading-relaxed opacity-90">{tier1Error.message}</p>
            </div>
          </div>
          <div>
            <Button type="button" variant="secondary" size="sm" data-constitution-retry="" className="max-sm:min-h-touch" onClick={() => void loadTier1(true)}>
              <RotateCcw aria-hidden className="size-3.5" strokeWidth={1.75} />
              {t('settings.constitution.retry')}
            </Button>
          </div>
        </div>
      )}

      {/* Tier 1: Core Constitution */}
      {!tier1Error && (
      <section data-constitution-tier1="" className="flex flex-col gap-4 rounded-xl border border-border bg-surface p-4 sm:p-5">
        <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
          <div className="flex min-w-0 flex-col gap-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="rounded-md bg-brand/10 px-2 py-0.5 text-xs font-medium text-brand">
                {t('settings.constitution.tier1Label')}
              </span>
              <h3 className="text-sm font-semibold text-fg">{t('settings.constitution.tier1Title')}</h3>
            </div>
            <p className="text-xs text-fg-muted">{t('settings.constitution.tier1Hint')}</p>
          </div>
          {canEdit && (
            <div role="tablist" aria-label={t('settings.constitution.viewModeLabel')} className="flex w-full shrink-0 gap-1 rounded-lg bg-field p-1 sm:w-fit">
              <button
                type="button"
                role="tab"
                aria-selected={editorMode === 'edit'}
                data-constitution-tab="edit"
                onClick={() => setEditorMode('edit')}
                className={cn(
                  'min-h-touch flex-1 rounded-md px-3 text-xs font-medium transition-colors duration-fast sm:min-h-7 sm:flex-none',
                  editorMode === 'edit' ? 'bg-elevated text-fg shadow-raised' : 'text-fg-muted hover:text-fg',
                )}
              >
                {t('settings.constitution.tabEdit')}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={editorMode === 'diff'}
                data-constitution-tab="diff"
                onClick={() => setEditorMode('diff')}
                className={cn(
                  'min-h-touch flex-1 rounded-md px-3 text-xs font-medium transition-colors duration-fast sm:min-h-7 sm:flex-none',
                  editorMode === 'diff' ? 'bg-elevated text-fg shadow-raised' : 'text-fg-muted hover:text-fg',
                )}
              >
                {t('settings.constitution.tabDiff')}
              </button>
            </div>
          )}
        </div>

        {/* Active version metadata */}
        {active && (
          <dl className="grid grid-cols-1 gap-x-6 gap-y-2.5 rounded-lg bg-bg p-3.5 text-xs sm:grid-cols-2">
            <div className="flex items-center justify-between gap-3 sm:min-h-7 sm:justify-start">
              <dt className="shrink-0 text-fg-subtle sm:w-16">{t('settings.constitution.metaVersion')}</dt>
              <dd className="font-mono font-medium text-fg">v{active.seq}</dd>
            </div>
            <div className="flex items-center justify-between gap-3 sm:min-h-7 sm:justify-start">
              <dt className="shrink-0 text-fg-subtle sm:w-16">{t('settings.constitution.metaHash')}</dt>
              <dd><CopyHashButton sha256={active.sha256} /></dd>
            </div>
            <div className="flex items-center justify-between gap-3 sm:min-h-7 sm:justify-start">
              <dt className="shrink-0 text-fg-subtle sm:w-16">{t('settings.constitution.metaUpdated')}</dt>
              <dd className="text-fg">{formatDateTime(active.createdAt)}</dd>
            </div>
            <div className="flex items-center justify-between gap-3 sm:min-h-7 sm:justify-start">
              <dt className="shrink-0 text-fg-subtle sm:w-16">{t('settings.constitution.metaAuthor')}</dt>
              <dd className="truncate font-mono text-fg">{active.authorId}</dd>
            </div>
            {active.summary && (
              <div className="flex flex-col gap-0.5 border-t border-border/60 pt-2 sm:col-span-2 sm:flex-row sm:items-baseline sm:gap-3">
                <dt className="shrink-0 text-fg-subtle sm:w-16">{t('settings.constitution.metaSummary')}</dt>
                <dd className="break-words text-fg">{active.summary}</dd>
              </div>
            )}
          </dl>
        )}

        {tier1Loading && !active && !tier1Error ? (
          <p className="py-6 text-center text-xs text-fg-muted">{t('common.loading')}</p>
        ) : canEdit ? (
          <div className="flex flex-col gap-3">
            {editorMode === 'edit' ? (
              <div className="flex flex-col gap-2">
                <label htmlFor="constitution-content" className="sr-only">
                  {t('settings.constitution.contentLabel')}
                </label>
                <Textarea
                  id="constitution-content"
                  data-constitution-editor=""
                  value={draftContent}
                  onChange={(e) => {
                    setTier1Notice(null);
                    setDraftContent(e.target.value);
                  }}
                  placeholder={t('settings.constitution.contentPlaceholder')}
                  rows={12}
                  spellCheck={false}
                  disabled={saving || rollingBack}
                  className="min-h-64 resize-y bg-field font-mono text-xs leading-relaxed"
                />
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                  <span className={cn('font-mono', validation.bytes > CONSTITUTION_MAX_BYTES ? 'text-danger' : 'text-fg-subtle')}>
                    {t('settings.constitution.byteCount', {
                      used: formatBytesCompact(validation.bytes),
                      max: formatBytesCompact(CONSTITUTION_MAX_BYTES),
                    })}
                  </span>
                  {dirty && (
                    <span className="rounded-full bg-warning/10 px-2 py-0.5 text-xs font-medium text-warning">
                      {t('settings.constitution.unsavedChanges')}
                    </span>
                  )}
                </div>
              </div>
            ) : (
              <DiffBlock
                diff={draftDiff ?? { lines: [], added: 0, removed: 0, truncated: false }}
                truncatedLabel={t('settings.constitution.diffTruncated')}
                emptyLabel={t('settings.constitution.diffEmpty')}
              />
            )}

            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2">
                <label htmlFor="constitution-summary" className="text-xs font-medium text-fg-muted">
                  {t('settings.constitution.summaryLabel')}
                </label>
                <span className={cn('font-mono text-xs', [...draftSummary.trim()].length > CONSTITUTION_SUMMARY_MAX_CHARS ? 'text-danger' : 'text-fg-subtle')}>
                  {[...draftSummary.trim()].length} / {CONSTITUTION_SUMMARY_MAX_CHARS}
                </span>
              </div>
              <Input
                id="constitution-summary"
                data-constitution-summary=""
                value={draftSummary}
                onChange={(e) => setDraftSummary(e.target.value)}
                placeholder={t('settings.constitution.summaryPlaceholder')}
                disabled={saving || rollingBack}
                className="bg-field text-sm max-sm:min-h-touch"
              />
            </div>

            {!validation.ok && dirty && (
              <p role="alert" data-constitution-validation="" className="text-xs text-danger">
                {validation.reason === 'empty'
                  ? t('settings.constitution.errEmpty')
                  : validation.reason === 'tooLarge'
                    ? t('settings.constitution.errTooLarge')
                    : t('settings.constitution.errSummaryTooLong')}
              </p>
            )}

            <div className="flex flex-wrap items-center justify-end gap-2 border-t border-border pt-3">
              {dirty && (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  data-constitution-discard=""
                  disabled={saving || rollingBack}
                  className="max-sm:min-h-touch"
                  onClick={() => {
                    setDraftContent(active?.content ?? '');
                    setDraftSummary('');
                    setEditorMode('edit');
                    setSaveConflict(null);
                    setTier1Notice(null);
                  }}
                >
                  {t('settings.constitution.discard')}
                </Button>
              )}
              <Button
                type="button"
                size="sm"
                data-constitution-save=""
                disabled={!dirty || !validation.ok || saving || rollingBack || tier1Loading}
                className="max-sm:min-h-touch"
                onClick={() => setSaveConfirmOpen(true)}
              >
                {saving ? t('settings.constitution.saving') : t('settings.constitution.saveButton')}
              </Button>
            </div>
          </div>
        ) : (
          /* Member / Read-only state */
          <div data-constitution-readonly="" className="flex flex-col gap-3">
            <p className="flex items-start gap-2 rounded-lg bg-bg px-3 py-2.5 text-xs text-fg-muted">
              <Lock aria-hidden className="mt-0.5 size-3.5 shrink-0 text-fg-subtle" strokeWidth={1.8} />
              <span>{t('settings.constitution.readonlyExplain')}</span>
            </p>
            {active ? (
              <pre
                data-constitution-readonly-text=""
                className="max-h-96 overflow-auto whitespace-pre-wrap break-words rounded-lg border border-border bg-field p-4 font-mono text-xs leading-relaxed text-fg"
              >
                {active.content}
              </pre>
            ) : (
              <p className="rounded-lg border border-dashed border-border bg-field px-4 py-8 text-center text-xs text-fg-muted">
                {t('settings.constitution.emptyReadonly')}
              </p>
            )}
          </div>
        )}
      </section>
      )}

      {/* Admin-only version history & rollback */}
      {sessionIsAdmin && !serverReadOnly && !tier1Error && (
        <section data-constitution-history="" className="flex flex-col gap-4 rounded-xl border border-border bg-surface p-4 sm:p-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <History aria-hidden className="size-4 text-fg-subtle" strokeWidth={1.8} />
              <h3 className="text-sm font-semibold text-fg">{t('settings.constitution.historyTitle')}</h3>
            </div>
            <span className="text-xs text-fg-subtle">
              {t('settings.constitution.historyCount', { count: sortedVersions.length })}
            </span>
          </div>

          {historyError && (
            <p className="rounded-lg bg-danger/10 px-3 py-2 text-xs text-danger">{historyError}</p>
          )}

          {(historyLoading || (tier1Loading && history === null)) && sortedVersions.length === 0 ? (
            <p data-constitution-history-loading="" className="py-4 text-center text-xs text-fg-muted">{t('common.loading')}</p>
          ) : sortedVersions.length === 0 ? (
            <p className="rounded-lg border border-dashed border-border bg-field px-4 py-6 text-center text-xs text-fg-muted">
              {t('settings.constitution.historyEmpty')}
            </p>
          ) : (
            <ul className="flex flex-col divide-y divide-border overflow-hidden rounded-lg border border-border bg-bg">
              {sortedVersions.map((v) => {
                const isOpen = inspectedSeq === v.seq;
                return (
                  <li key={v.seq} data-constitution-version={v.seq} className="flex flex-col gap-3 p-3 sm:p-3.5">
                    <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                      <div className="flex min-w-0 flex-1 flex-col gap-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-mono text-xs font-semibold text-fg">v{v.seq}</span>
                          {v.active && (
                            <span className="rounded-full bg-success/10 px-2 py-0.5 text-xs font-medium text-success">
                              {t('settings.constitution.activeBadge')}
                            </span>
                          )}
                          <span className="rounded bg-surface px-1.5 py-0.5 font-mono text-xs text-fg-muted">
                            {shortHash(v.sha256, 10)}
                          </span>
                          <span className="text-xs text-fg-subtle">{formatDateTime(v.createdAt)}</span>
                        </div>
                        <p className="break-words text-xs text-fg-muted">
                          {v.summary || t('settings.constitution.noSummary')}
                        </p>
                        <p className="truncate font-mono text-xs text-fg-subtle">{v.authorId}</p>
                      </div>
                      <div className="flex flex-wrap items-center gap-2">
                        <Button
                          type="button"
                          variant="secondary"
                          size="sm"
                          data-constitution-inspect={v.seq}
                          className="max-sm:min-h-touch"
                          onClick={() => void inspectVersion(v.seq)}
                        >
                          {isOpen ? <EyeOff aria-hidden className="size-3.5" strokeWidth={1.75} /> : <Eye aria-hidden className="size-3.5" strokeWidth={1.75} />}
                          {isOpen ? t('settings.constitution.hideVersion') : t('settings.constitution.inspectVersion')}
                        </Button>
                        {!v.active && (
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            data-constitution-rollback={v.seq}
                            disabled={rollingBack || saving}
                            className="max-sm:min-h-touch"
                            onClick={() => setRollbackTarget(v)}
                          >
                            <RotateCcw aria-hidden className="size-3.5" strokeWidth={1.75} />
                            {t('settings.constitution.rollbackButton')}
                          </Button>
                        )}
                      </div>
                    </div>

                    {isOpen && (
                      <div data-constitution-version-panel={v.seq} className="flex flex-col gap-2 border-t border-border pt-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <span className="font-mono text-xs text-fg-subtle">
                            {t('settings.constitution.snapshotTitle', { seq: v.seq })}
                          </span>
                          <div className="flex gap-1 rounded-md bg-surface p-0.5">
                            <button
                              type="button"
                              onClick={() => setInspectMode('content')}
                              className={cn(
                                'min-h-touch rounded px-2.5 text-xs sm:min-h-6',
                                inspectMode === 'content' ? 'bg-elevated font-medium text-fg shadow-raised' : 'text-fg-muted hover:text-fg',
                              )}
                            >
                              {t('settings.constitution.tabContent')}
                            </button>
                            <button
                              type="button"
                              onClick={() => setInspectMode('diff')}
                              className={cn(
                                'min-h-touch rounded px-2.5 text-xs sm:min-h-6',
                                inspectMode === 'diff' ? 'bg-elevated font-medium text-fg shadow-raised' : 'text-fg-muted hover:text-fg',
                              )}
                            >
                              {t('settings.constitution.tabDiffVsActive')}
                            </button>
                          </div>
                        </div>
                        {inspectedLoading ? (
                          <p className="py-3 text-xs text-fg-muted">{t('common.loading')}</p>
                        ) : inspectedError ? (
                          <p role="alert" className="rounded-lg bg-danger/10 px-3 py-2 text-xs text-danger">{inspectedError}</p>
                        ) : inspectMode === 'content' && inspectedDetail ? (
                          <pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words rounded-lg border border-border bg-field p-3 font-mono text-xs leading-relaxed text-fg">
                            {inspectedDetail.content}
                          </pre>
                        ) : inspectedDiff ? (
                          <DiffBlock
                            diff={inspectedDiff}
                            truncatedLabel={t('settings.constitution.diffTruncated')}
                            emptyLabel={t('settings.constitution.diffMatchesActive')}
                          />
                        ) : null}
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          )}

          {sortedEvents.length > 0 && (
            <div className="flex flex-col gap-2 border-t border-border pt-3">
              <h4 className="text-xs font-medium text-fg-muted">{t('settings.constitution.eventsTitle')}</h4>
              <ul className="flex flex-col gap-1.5 text-xs text-fg-muted">
                {sortedEvents.slice(0, 10).map((ev, i) => (
                  <li key={`${ev.at}-${ev.seq}-${i}`} className="flex flex-wrap items-center gap-x-2 gap-y-0.5 rounded-md bg-bg px-2.5 py-1.5">
                    <span className="font-medium text-fg">{t('settings.constitution.eventRollback', { seq: ev.seq })}</span>
                    <span className="font-mono text-fg-subtle">{ev.by}</span>
                    <span className="text-fg-subtle">{formatDateTime(ev.at)}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </section>
      )}

      {/* Tier 2: Per-user additive instructions */}
      <section data-constitution-tier2="" className="flex flex-col gap-4 rounded-xl border border-border bg-surface p-4 sm:p-5">
        <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
          <div className="flex min-w-0 flex-col gap-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="rounded-md bg-field px-2 py-0.5 text-xs font-medium text-fg-muted">
                {t('settings.constitution.tier2Label')}
              </span>
              <h3 className="text-sm font-semibold text-fg">{t('settings.constitution.tier2Title')}</h3>
            </div>
            <p className="text-xs text-fg-muted">{t('settings.constitution.tier2Hint')}</p>
          </div>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="w-fit shrink-0 max-sm:min-h-touch"
            onClick={() => openSettingsPage('Assistant')}
          >
            {t('settings.constitution.openResponseStyle')}
          </Button>
        </div>

        {tier2Notice && (
          <div
            role="status"
            data-constitution-tier2-notice=""
            className={cn(
              'flex items-center gap-2 rounded-lg px-3 py-2 text-xs',
              tier2Notice.ok ? 'bg-success/10 text-success' : 'bg-danger/10 text-danger',
            )}
          >
            {tier2Notice.ok ? <Check aria-hidden className="size-3.5 shrink-0" strokeWidth={2} /> : <AlertTriangle aria-hidden className="size-3.5 shrink-0" strokeWidth={2} />}
            <span>{tier2Notice.text}</span>
          </div>
        )}

        {tier2Error ? (
          <p className="rounded-lg bg-danger/10 px-3 py-2 text-xs text-danger">{tier2Error}</p>
        ) : tier2Loading ? (
          <p className="py-4 text-center text-xs text-fg-muted">{t('common.loading')}</p>
        ) : (
          <div className="flex flex-col gap-3">
            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2">
                <label htmlFor="constitution-tier2-text" className="text-xs font-medium text-fg-muted">
                  {t('settings.constitution.tier2TextLabel')}
                </label>
                <span className={cn('font-mono text-xs', tier2Over ? 'text-danger' : 'text-fg-subtle')}>
                  {tier2Text.length} / {tier2Max}
                </span>
              </div>
              <Textarea
                id="constitution-tier2-text"
                data-constitution-tier2-editor=""
                value={tier2Text}
                onChange={(e) => {
                  setTier2Notice(null);
                  setTier2Text(e.target.value);
                }}
                placeholder={t('settings.constitution.tier2Placeholder')}
                rows={4}
                disabled={tier2Saving || instructions === null}
                className="resize-y bg-field text-sm leading-relaxed"
              />
            </div>

            <div className="flex flex-col gap-1.5 sm:max-w-xs">
              <label htmlFor="constitution-tier2-lang" className="text-xs font-medium text-fg-muted">
                {t('settings.constitution.tier2LangLabel')}
              </label>
              <Input
                id="constitution-tier2-lang"
                value={tier2Lang}
                onChange={(e) => {
                  setTier2Notice(null);
                  setTier2Lang(e.target.value);
                }}
                placeholder={t('settings.constitution.tier2LangPlaceholder')}
                disabled={tier2Saving || instructions === null}
                className="bg-field text-sm max-sm:min-h-touch"
              />
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border pt-3">
              <p className="text-xs text-fg-subtle">{t('settings.constitution.precedentFootnote')}</p>
              <Button
                type="button"
                variant="secondary"
                size="sm"
                data-constitution-tier2-save=""
                disabled={!tier2Dirty || tier2Over || tier2Saving || instructions === null}
                className="max-sm:min-h-touch"
                onClick={() => void saveTier2()}
              >
                {tier2Saving ? t('settings.constitution.saving') : t('settings.constitution.tier2SaveButton')}
              </Button>
            </div>
          </div>
        )}
      </section>

      {/* Save new Tier 1 version confirmation dialog */}
      <AlertDialog open={saveConfirmOpen} onOpenChange={setSaveConfirmOpen}>
        <AlertDialogContent data-constitution-save-dialog="">
          <AlertDialogHeader>
            <AlertDialogTitle>{t('settings.constitution.saveDialogTitle', { seq: targetSeq })}</AlertDialogTitle>
            <AlertDialogDescription>
              {t('settings.constitution.saveDialogBody', {
                seq: targetSeq,
                bytes: formatBytesCompact(validation.bytes),
                added: draftDiff?.added ?? 0,
                removed: draftDiff?.removed ?? 0,
                summary: validation.ok && validation.trimmedSummary ? validation.trimmedSummary : t('settings.constitution.noSummary'),
              })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel className="max-sm:min-h-touch">{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              data-constitution-confirm-save=""
              className={cn(buttonVariants({ size: 'sm' }), 'max-sm:min-h-touch')}
              onClick={() => void confirmSave()}
            >
              {t('settings.constitution.saveDialogConfirm', { seq: targetSeq })}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      {/* Rollback confirmation dialog */}
      <AlertDialog open={rollbackTarget !== null} onOpenChange={(open) => { if (!open) setRollbackTarget(null); }}>
        <AlertDialogContent data-constitution-rollback-dialog="">
          <AlertDialogHeader>
            <AlertDialogTitle>
              {rollbackTarget ? t('settings.constitution.rollbackDialogTitle', { seq: rollbackTarget.seq }) : ''}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {rollbackTarget
                ? t('settings.constitution.rollbackDialogBody', {
                    seq: rollbackTarget.seq,
                    hash: shortHash(rollbackTarget.sha256, 12),
                    summary: rollbackTarget.summary || t('settings.constitution.noSummary'),
                  })
                : ''}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel className="max-sm:min-h-touch">{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              data-constitution-confirm-rollback=""
              className={cn(buttonVariants({ size: 'sm' }), 'max-sm:min-h-touch')}
              onClick={() => void confirmRollback()}
            >
              {rollbackTarget ? t('settings.constitution.rollbackDialogConfirm', { seq: rollbackTarget.seq }) : ''}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
