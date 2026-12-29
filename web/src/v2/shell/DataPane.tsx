import { useCallback, useEffect, useRef, useState } from 'react';
import { Button, buttonVariants } from '../components/ui/button';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { readConversationsFiles } from '../../shared/readExport';
import { restorePatch } from '../../shared/chat-archive';
import { downloadConversations, fetchRetention, importConversations, importSummary, saveRetention, type ImportResult, type Retention } from '../data/account-data';
import { useOptionalWorkspace, type ChatRow } from '../data/workspace';
import { plainError } from '../lib/errors';
import { Choice, Row, Section } from './SettingsPanes';
import '../i18n/common';
import '../i18n/account';
import { t as tNow, useT } from '../i18n';
import { formatDay } from '../i18n/format';

// G5 Your data: export, import, how long chats are kept, and archived chats. For every member; every request is
// classic's own (components/data/DataSettings, RetentionSetting, ArchivedChats) and belongs to the signed-in person.
// Automatic deletion is off by default. Choosing a period always opens a confirmation that says how many chats would
// go right now and that it cannot be undone; turning it off needs no confirmation because it deletes nothing.

const ARCHIVE_SHOWN = 10;

type Pending = { days: number; count: number };

const ago = (ms?: number) => (ms ? formatDay(ms) : tNow('account.data.unknown'));

/** `archive={false}` where archived chats have a page of their own (the desktop sidebar). */
export function DataPane({ archive = true }: { archive?: boolean }) {
  return (
    <>
      <ExportImport />
      <RetentionSection />
      {archive && <ArchivedSection />}
    </>
  );
}

function ExportImport() {
  const t = useT();
  const ws = useOptionalWorkspace();
  const refresh = ws?.refresh ?? (async () => {});
  const picker = useRef<HTMLInputElement>(null);
  const busyNow = useRef(false);
  const [busy, setBusy] = useState<'' | 'export' | 'import'>('');
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);

  const run = async (kind: 'export' | 'import', task: () => Promise<string>, failed: (e: unknown) => string) => {
    if (busyNow.current) return;
    busyNow.current = true;
    setBusy(kind);
    setMessage(null);
    try { setMessage({ ok: true, text: await task() }); }
    catch (e) { setMessage({ ok: false, text: failed(e) }); }
    finally { busyNow.current = false; setBusy(''); if (picker.current) picker.current.value = ''; }
  };

  const doImport = (file: File) => {
    const all: ImportResult = { imported: 0, skipped: [], projectsCreated: 0 };
    let parts = 0;
    return run('import', async () => {
      try {
        for await (const text of readConversationsFiles(file)) {
          let parsed: unknown;
          try { parsed = JSON.parse(text); } catch { throw new Error(t('account.data.notAnExport')); }
          const part = await importConversations(parsed);
          parts += 1;
          all.imported += part.imported;
          all.skipped = all.skipped.concat(part.skipped);
          all.projectsCreated += part.projectsCreated;
        }
      } finally {
        if (parts) await refresh().catch(() => undefined);
      }
      return importSummary(all);
    }, (e) => (parts ? `${importSummary(all)} ${t('account.data.importStopped')}` : plainError(e, t('account.data.importFailed'))));
  };

  return (
    <Section title={t('account.data.title')} hint={t('account.data.hint')}>
      <Row label={t('account.data.exportLabel')} hint={t('account.data.exportHint')}>
        <Button variant="secondary" disabled={busy !== ''} onClick={() => void run('export', async () => t('account.data.downloaded', { name: await downloadConversations() }), (e) => plainError(e, t('account.data.exportFailed')))}>
          {busy === 'export' ? t('account.data.preparing') : t('account.data.export')}
        </Button>
      </Row>
      <Row label={t('account.data.importLabel')} hint={t('account.data.importHint')}>
        <input
          ref={picker}
          type="file"
          hidden
          accept=".zip,.json,application/zip,application/json"
          aria-label={t('account.data.fileLabel')}
          onChange={(e) => { const file = e.currentTarget.files?.[0]; if (file) void doImport(file); }}
        />
        <Button variant="secondary" disabled={busy !== ''} onClick={() => picker.current?.click()}>{busy === 'import' ? t('account.data.importing') : t('account.data.chooseFile')}</Button>
      </Row>
      {message && <p role={message.ok ? 'status' : 'alert'} className={message.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>{message.text}</p>}
    </Section>
  );
}

function RetentionSection() {
  const t = useT();
  const ws = useOptionalWorkspace();
  const refresh = ws?.refresh ?? (async () => {});
  const [state, setState] = useState<Retention | null>(null);
  const [loadError, setLoadError] = useState('');
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const busyNow = useRef(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const asked = useRef(0);

  const load = useCallback(async () => {
    const mine = ++asked.current;
    setLoading(true);
    try {
      const s = await fetchRetention();
      if (mine === asked.current) { setState(s); setLoadError(''); }
    } catch {
      if (mine === asked.current) setLoadError(t('account.data.retentionLoadFailed'));
    } finally {
      if (mine === asked.current) setLoading(false);
    }
  }, []);
  useEffect(() => { void load(); return () => { asked.current += 1; }; }, [load]);

  const apply = async (days: number, confirmDeletes: number) => {
    if (busyNow.current) return;
    busyNow.current = true;
    setBusy(true);
    setMessage(null);
    try {
      const { deleted } = await saveRetention(days, confirmDeletes);
      setMessage({
        ok: true,
        text: days
          ? [t.plural('account.data.retentionOn', days), deleted ? t.plural('account.data.deletedNow', deleted) : '', t('account.data.pinnedKept')].filter(Boolean).join(' ')
          : t('account.data.retentionOff'),
      });
      if (deleted) await refresh().catch(() => undefined);
    } catch (e) {
      setMessage({ ok: false, text: plainError(e, t('common.didNotSave')) });
      // A refused or half-finished sweep may already have deleted chats: show what is there now.
      await refresh().catch(() => undefined);
    } finally {
      await load();
      busyNow.current = false;
      setBusy(false);
      setPending(null);
    }
  };

  // Count again at the moment of choosing: chats may have aged or arrived since the page loaded.
  const choose = async (days: number) => {
    if (busyNow.current || !state || days === state.days) return;
    if (days === 0) { await apply(0, 0); return; }
    busyNow.current = true;
    setBusy(true);
    setMessage(null);
    try {
      const fresh = await fetchRetention();
      setState(fresh);
      setPending({ days, count: fresh.preview[String(days)] || 0 });
    } catch (e) {
      setMessage({ ok: false, text: plainError(e, t('account.data.checkFailed')) });
    } finally { busyNow.current = false; setBusy(false); }
  };

  // The choice is off while the server counts and saves, and the question has no button of its own, so the focus would end nowhere: it goes back to what is chosen.
  const choiceRef = useRef<HTMLDivElement>(null);
  const owed = useRef(false);
  const giveBack = useCallback(() => {
    if (!owed.current || busyNow.current) return;
    const chosen = choiceRef.current?.querySelector<HTMLButtonElement>('[role="radio"][aria-checked="true"]');
    if (!chosen || chosen.disabled) return;
    owed.current = false;
    if (!document.activeElement || document.activeElement === document.body) chosen.focus();
  }, []);
  useEffect(() => { if (!pending) giveBack(); }, [busy, pending, state, giveBack]);
  const periods = state ? (state.days && !state.periods.includes(state.days) ? [...state.periods, state.days].sort((a, b) => a - b) : state.periods) : [];
  const options: (readonly [string, string])[] = [['0', t('common.never')], ...periods.map((d) => [String(d), t.plural('account.data.afterDays', d)] as const)];

  return (
    <Section title={t('account.data.retentionTitle')} hint={t('account.data.retentionHint')}>
      {loadError && (
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{loadError}</p>
          <Button size="sm" variant="secondary" disabled={loading} onClick={() => void load()}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {loading && !state && !loadError && <p role="status" className="text-xs text-fg-subtle">{t('common.loading')}</p>}
      <div ref={choiceRef}>
        <Choice label={t('account.data.retentionChoice')} value={state ? String(state.days) : ''} disabled={!state || busy} options={options}
          onChange={(v) => { owed.current = !!choiceRef.current?.contains(document.activeElement); void choose(Number(v)); }} />
      </div>
      <p className="rounded-lg p-3 text-xs text-fg-muted bg-warning/10">
        {t('account.data.careful')}
      </p>
      {state && state.days > 0 && <p className="text-xs text-fg-muted">{t.plural('account.data.rightNow', state.days)}</p>}
      {message && <p role={message.ok ? 'status' : 'alert'} className={message.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>{message.text}</p>}

      <AlertDialog open={!!pending} onOpenChange={(o) => { if (!o) setPending(null); }}>
        <AlertDialogContent onCloseAutoFocus={(e) => { e.preventDefault(); owed.current = true; giveBack(); }}>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('account.data.confirmTitle')}</AlertDialogTitle>
            <AlertDialogDescription>
              {pending && (
                <>
                  {t.plural('account.data.confirmBody', pending.days)}{' '}
                  {pending.count > 0
                    ? <strong>{t.plural('account.data.confirmNow', pending.count)}</strong>
                    : t('account.data.confirmNone')}{' '}
                  {t('account.data.cannotUndo')}
                </>
              )}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('account.data.keepChats')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} onClick={() => { const p = pending; setPending(null); if (p) void apply(p.days, p.count); }}>
              {pending && pending.count > 0 ? t('account.data.turnOnDelete', { count: pending.count }) : t('account.data.turnOn')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Section>
  );
}

export function ArchivedSection() {
  const t = useT();
  const ws = useOptionalWorkspace();
  const chats = ws?.chats ?? [];
  const projects = ws?.projects ?? [];
  const loaded = ws?.loaded ?? false;
  const error = ws?.error ?? null;
  const patchChat = ws?.patchChat ?? (async () => {});
  const [shown, setShown] = useState(ARCHIVE_SHOWN);
  const [busy, setBusy] = useState('');
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const archived = chats.filter((c) => c.archived);
  const where = (c: ChatRow) => projects.find((p) => p.id === c.projectId)?.name;

  const restore = async (c: ChatRow) => {
    if (busy) return;
    setBusy(c.id);
    setMessage(null);
    try {
      await patchChat(c, restorePatch());
      setMessage({ ok: true, text: t('account.data.restored', { title: c.title || t('account.data.untitled') }) });
    } catch (e) {
      setMessage({ ok: false, text: plainError(e, t('account.data.restoreFailed')) });
    } finally { setBusy(''); }
  };

  return (
    <div data-settings-section="archive">
      <Section title={t('account.data.archivedTitle')} hint={t('account.data.archivedHint')}>
      {!loaded && <p role="status" className="text-xs text-fg-subtle">{t('common.loading')}</p>}
      {loaded && error && <p role="alert" className="text-xs text-danger">{t('account.data.archivedFailed')}</p>}
      {loaded && !error && archived.length === 0 && <p className="text-xs text-fg-subtle">{t('account.data.archivedNone')}</p>}
      {archived.length > 0 && <p className="text-xs text-fg-muted">{t.plural('account.data.archivedCount', archived.length)}</p>}
      <ul aria-label={t('account.data.archivedTitle')} className="flex flex-col gap-2">
        {archived.slice(0, shown).map((c) => (
          <li key={`${c.projectId ?? ''}/${c.id}`}>
            <Row label={c.title || t('account.data.untitled')} hint={`${where(c) ? `${where(c)} · ` : ''}${t('account.data.lastUsed', { when: ago(c.updatedAt) })}`}>
              <Button size="sm" variant="secondary" disabled={!!busy} aria-label={t('account.data.restoreLabel', { title: c.title || t('account.data.untitledLower') })} onClick={() => void restore(c)}>{busy === c.id ? t('account.data.restoring') : t('account.data.restore')}</Button>
            </Row>
          </li>
        ))}
      </ul>
      {archived.length > shown && <Button size="sm" variant="ghost" className="self-start" onClick={() => setShown((n) => n + ARCHIVE_SHOWN)}>{t('account.data.showMore', { count: Math.min(ARCHIVE_SHOWN, archived.length - shown) })}</Button>}
      {message && <p role={message.ok ? 'status' : 'alert'} className={message.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>{message.text}</p>}
      </Section>
    </div>
  );
}
