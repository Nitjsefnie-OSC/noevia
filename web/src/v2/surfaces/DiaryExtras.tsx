import { useCallback, useEffect, useRef, useState } from 'react';
import { FileText } from 'lucide-react';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { Switch } from '../components/ui/switch';
import { Confirm } from '../shell/DevicesPane';
import { deleteCopy, fileRows, type FileRow } from '../lib/projects-model';
import { fetchExtras, setUpExtras } from '../data/diary-api';
import { deleteProjectFile, deleteProjectImage, fetchToolboxes, saveProjectConfig } from '../../shared/api';
import { filesAfterRemoval } from '../../shared/project-files';
import { toolboxCopy } from '../../shared/toolbox-copy';
import { t as sharedT } from '../../shared/i18n';
import type { Project, Toolbox } from '../../shared/types';
import { useT } from '../i18n';
import '../i18n/diary';
import '../i18n/common';

/**
 * The Diary assistant's extra attachments: tool sets, and files added earlier, it may use besides your Diary, kept apart from your entries and
 * off by default. Reading them (GET /api/diary/context) changes nothing; "Set up" makes the separate place for them
 * (POST /api/diary/context). Files added earlier are listed and removed with the project file routes (none are added here any more), and tool sets are switched on and off on
 * that same place. Nothing here touches the Diary's own files.
 */
export function DiaryExtras() {
  const t = useT();
  const [project, setProject] = useState<Project | null | undefined>(undefined);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);

  const load = useCallback(async () => {
    setError('');
    try { const p = await fetchExtras(); if (live.current) setProject(p); }
    catch (e) { if (live.current) { setError(plainError(e, t('diary.ex.loadFailed'))); setProject((cur) => (cur === undefined ? null : cur)); } }
  }, []);
  // Read when the tab opens and when the window comes back into view; adding or removing something reads it again.
  useEffect(() => {
    void load();
    const onWake = () => { if (document.visibilityState !== 'hidden') void load(); };
    window.addEventListener('focus', onWake);
    return () => window.removeEventListener('focus', onWake);
  }, [load]);

  const setUp = async () => {
    setBusy(true); setError('');
    try { const p = await setUpExtras(); if (live.current) setProject(p); }
    catch (e) { if (live.current) setError(plainError(e, t('diary.ex.setupFailed'))); }
    finally { if (live.current) setBusy(false); }
  };

  return (
    <section aria-label={t('diary.ex.aria')} className="flex flex-col gap-3">
      <h2 className="text-sm font-medium text-fg">{t('diary.ex.title')}</h2>
      <p className="text-sm text-fg-muted">{t('diary.ex.intro')}</p>
      {error && (
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-sm text-danger">{error}</p>
          <Button size="sm" variant="secondary" onClick={() => void load()}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {project === undefined && !error && <p role="status" className="text-sm text-fg-subtle">{t('diary.ex.loading')}</p>}
      {project === null && (
        <div className="flex flex-col items-start gap-2 text-sm">
          <p className="text-fg-muted">{t('diary.ex.notSetUp')}</p>
          <Button variant="outline" disabled={busy} onClick={() => void setUp()}>{busy ? t('diary.ex.settingUp') : t('diary.ex.setUp')}</Button>
        </div>
      )}
      {project && (
        <>
          <ExtraFiles project={project} reload={load} />
          <ExtraTools project={project} reload={load} />
        </>
      )}
    </section>
  );
}

/** Files added before adding them here was taken away: still in use, listed and removable. With none there is nothing to show. */
function ExtraFiles({ project, reload }: { project: Project; reload: () => Promise<void> }) {
  const t = useT();
  const [asking, setAsking] = useState<FileRow | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const { rows } = fileRows(project);

  const remove = async (row: FileRow) => {
    setBusy(true); setError('');
    try {
      if (row.kind === 'image') await deleteProjectImage(project.id, row.path);
      else if (row.action === 'delete') await deleteProjectFile(project.id, row.path);
      else await saveProjectConfig(project.id, { files: filesAfterRemoval(project.files, row.path) });
      await reload();
    } catch (e) { setError(plainError(e, t('diary.ex.removeFailed'))); }
    finally { setBusy(false); }
  };
  const copy = asking ? deleteCopy(asking) : null;
  if (rows.length === 0) return null;

  return (
    <div className="flex flex-col gap-2 rounded-lg p-3 bg-surface">
      <h3 className="text-sm font-medium text-fg">{t('diary.ex.files')}</h3>
      {rows.length > 0 && (
        <ul aria-label={t('diary.ex.extraFiles')} className="flex list-none flex-col">
          {rows.map((r) => (
            <li key={r.key} className="flex items-center gap-2 border-t border-border py-2 text-sm first:border-t-0">
              <FileText className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-hidden />
              <span className="flex min-w-0 flex-1 flex-col"><span className="truncate" title={r.name}>{r.name}</span><span className="truncate text-xs text-fg-subtle">{r.status}</span></span>
              {r.action !== 'none' && <Button variant="ghost" size="sm" disabled={busy} aria-label={t(r.action === 'delete' ? 'diary.ex.deleteLabel' : 'diary.ex.removeLabel', { name: r.label })} onClick={() => setAsking(r)}>{r.action === 'delete' ? t('common.delete') : t('common.remove')}</Button>}
            </li>
          ))}
        </ul>
      )}
      {error && <p role="alert" className="text-sm text-danger">{error}</p>}
      <Confirm
        open={asking !== null}
        title={copy?.title ?? ''}
        body={copy?.body ?? ''}
        action={copy?.button ?? t('common.remove')}
        onConfirm={() => { const r = asking; setAsking(null); if (r) void remove(r); }}
        onClose={() => setAsking(null)}
      />
    </div>
  );
}

function ExtraTools({ project, reload }: { project: Project; reload: () => Promise<void> }) {
  const t = useT();
  const [boxes, setBoxes] = useState<Toolbox[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  useEffect(() => {
    let live = true;
    fetchToolboxes().then((r) => { if (live) setBoxes(r.toolboxes.filter((b) => !b.connector)); }).catch(() => { if (live) setFailed(true); });
    return () => { live = false; };
  }, []);
  const current = project.toolboxes ?? ['core'];
  const toggle = async (id: string) => {
    const next = current.includes(id) ? current.filter((x) => x !== id) : [...current, id];
    setBusy(true); setError('');
    try { await saveProjectConfig(project.id, { toolboxes: next }); await reload(); }
    catch (e) { setError(plainError(e, t('diary.ex.toolSaveFailed'))); }
    finally { setBusy(false); }
  };
  return (
    <fieldset className="flex min-w-0 flex-col gap-2 rounded-lg p-3 bg-surface">
      <legend className="px-1 text-sm font-medium text-fg">{t('diary.ex.toolSets')}</legend>
      <p className="text-xs text-fg-subtle">{t('diary.ex.toolsHint')}</p>
      {failed && <p role="alert" className="text-sm text-danger">{t('diary.ex.toolsFailed')}</p>}
      {!boxes && !failed && <p role="status" className="text-xs text-fg-subtle">{t('diary.ex.loadingTools')}</p>}
      {boxes && boxes.length === 0 && <p className="text-sm text-fg-subtle">{t('diary.ex.noToolSets')}</p>}
      {boxes && boxes.length > 0 && (
        <ul className="flex list-none flex-col gap-2">
          {boxes.map((b) => {
            const copy = toolboxCopy(sharedT, b);
            return (
              <li key={b.id} className="flex min-w-0 items-start gap-3">
                <Switch checked={current.includes(b.id)} disabled={busy} aria-label={copy.label} onCheckedChange={() => void toggle(b.id)} />
                <span className="flex min-w-0 flex-col"><span className="break-words text-sm text-fg">{copy.label}</span><span className="break-words text-xs text-fg-subtle">{copy.description}</span></span>
              </li>
            );
          })}
        </ul>
      )}
      {error && <p role="alert" className="text-sm text-danger">{error}</p>}
    </fieldset>
  );
}
