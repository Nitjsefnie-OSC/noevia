import { useCallback, useEffect, useRef, useState } from 'react';
import { Button, buttonVariants } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { fetchWorkspace, saveMemories } from '../../shared/api';
import { editOutcome, isCommitKey } from '../../shared/memory-edit';
import { fetchAccountMemory, saveAccountMemory, type AccountMemory } from '../data/account-data';
import { plainError } from '../lib/errors';
import { Row, Section } from './settings-ui';
import '../i18n/common';
import '../i18n/account';
import { t as tNow, useT } from '../i18n';

// G3 Memory: what the assistant remembers about the signed-in person (GET and PUT /api/account/memory, classic's
// MemorySettings). For every member. Only lines the person wrote are remembered: nothing is added automatically,
// and the pane says so. Forgetting one line, emptying an edit and clearing everything are each confirmed first.
// Each project's own lines are listed under Projects, with Forget for one line and Clear for the whole project (classic's Settings > Memory
// does the same: they are read from the project and saved back through the project's own settings, never through the account's list).

type Confirm = { kind: 'forget'; index: number } | { kind: 'clear' } | { kind: 'project-forget'; projectId: string; index: number } | { kind: 'project-clear'; projectId: string };
interface ProjectMemory { id: string; name: string; memories: string[] }

export function MemoryPane() {
  const t = useT();
  const [memory, setMemory] = useState<AccountMemory | null>(null);
  const [loadError, setLoadError] = useState('');
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const busyNow = useRef(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const [adding, setAdding] = useState('');
  const [editing, setEditing] = useState<{ index: number; text: string } | null>(null);
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const asked = useRef(0);
  // Each project's own lines (null until read; a failed read keeps the account half of the page working).
  const [projects, setProjects] = useState<ProjectMemory[] | null>(null);
  const [projectsError, setProjectsError] = useState(false);
  const loadProjects = useCallback(() => {
    setProjectsError(false);
    fetchWorkspace().then((w) => setProjects((w.projects || []).map((p) => ({ id: p.id, name: p.name, memories: Array.isArray(p.memories) ? p.memories : [] }))))
      .catch(() => { setProjects((cur) => cur ?? []); setProjectsError(true); });
  }, []);
  useEffect(loadProjects, [loadProjects]);

  const load = useCallback(async () => {
    const mine = ++asked.current;
    setLoading(true);
    try {
      const m = await fetchAccountMemory();
      if (mine === asked.current) { setMemory(m); setLoadError(''); }
    } catch {
      if (mine === asked.current) setLoadError(tNow('account.memory.loadFailed'));
    } finally {
      if (mine === asked.current) setLoading(false);
    }
  }, []);
  useEffect(() => { void load(); return () => { asked.current += 1; }; }, [load]);

  /** One change at a time. The list shown afterwards is the one the server sent back, so the screen is what is saved. */
  const write = async (memories: string[], useProjectMemories: boolean, done: string): Promise<boolean> => {
    if (busyNow.current) return false;
    busyNow.current = true;
    setBusy(true);
    setMessage(null);
    try {
      // The whole list is sent, so a list that changed elsewhere since this one was read (another tab, a device, the assistant itself) would be
      // overwritten by an older one. Read it again first: if it differs from what the person is looking at, show the current list and save nothing.
      const current = await fetchAccountMemory();
      if (memory && (current.useProjectMemories !== memory.useProjectMemories || current.memories.length !== memory.memories.length || current.memories.some((m, i) => m !== memory.memories[i]))) {
        setMemory(current);
        setEditing(null);
        setMessage({ ok: false, text: t('account.memory.changedElsewhere') });
        return false;
      }
      setMemory(await saveAccountMemory(memories, useProjectMemories));
      setMessage({ ok: true, text: done });
      return true;
    } catch (e) {
      setMessage({ ok: false, text: plainError(e, t('account.memory.saveFailed')) });
      return false;
    } finally {
      busyNow.current = false;
      setBusy(false);
    }
  };

  const lines = memory?.memories ?? [];
  const useProject = memory?.useProjectMemories ?? true;
  const maxItems = memory?.maxItems ?? 50;
  const maxChars = memory?.maxItemChars ?? 300;
  const full = lines.length >= maxItems;

  const add = async () => {
    const text = adding.replace(/\s+/g, ' ').trim();
    if (!text || !memory || full) return;
    if (await write([...lines, text], useProject, t('account.memory.remembered'))) setAdding('');
  };
  const saveEdit = async () => {
    if (!editing || !memory) return;
    const outcome = editOutcome(editing.text);
    // An emptied edit is a forget: ask first rather than deleting silently.
    if (outcome.kind === 'confirm-forget') { setConfirm({ kind: 'forget', index: editing.index }); return; }
    if (await write(lines.map((m, i) => (i === editing.index ? outcome.text : m)), useProject, t('account.memory.updated'))) setEditing(null);
  };
  const forgetLine = confirm?.kind === 'forget' ? lines[confirm.index] ?? '' : '';
  const withProjects = (projects ?? []).filter((p) => p.memories.length);
  const confirmProject = confirm && (confirm.kind === 'project-forget' || confirm.kind === 'project-clear') ? (projects ?? []).find((p) => p.id === confirm.projectId) : undefined;

  /** A change to one project's lines: saved through the project's own settings, the list shown afterwards is what the server kept, and the shared workspace is told. */
  const writeProject = async (project: ProjectMemory, memories: string[], done: string): Promise<boolean> => {
    if (busyNow.current) return false;
    busyNow.current = true;
    setBusy(true);
    setMessage(null);
    try {
      const answer = await saveMemories(project.id, memories, project.memories);
      const there = answer.saved ? answer.kept : answer.now;
      setProjects((list) => list?.map((p) => (p.id === project.id ? { ...p, memories: there } : p)) ?? null);
      // Changed on another device meanwhile: the list is the current one now, and he decides again.
      if (!answer.saved) { setMessage({ ok: false, text: t('account.memory.changedElsewhere') }); return false; }
      window.dispatchEvent(new Event('noevia:workspace-changed'));
      setMessage({ ok: true, text: done });
      return true;
    } catch {
      setMessage({ ok: false, text: t('account.memory.projectSaveFailed', { name: project.name }) });
      return false;
    } finally {
      busyNow.current = false;
      setBusy(false);
    }
  };

  return (
    <>
      <Section title={t('account.memory.title')} hint={t('account.memory.hint')}>
        {loading && !memory && <p role="status" className="text-xs text-fg-subtle">{t('common.loading')}</p>}
        {loadError && (
          <div className="flex flex-wrap items-center gap-2">
            <p role="alert" className="text-xs text-danger">{loadError}</p>
            <Button size="sm" variant="secondary" disabled={loading} onClick={() => void load()}>{t('common.tryAgain')}</Button>
          </div>
        )}
        {memory && lines.length === 0 && (
          <p className="rounded-lg bg-surface p-3 text-sm text-fg-muted">
            {t('account.memory.empty')}
          </p>
        )}
        {memory && lines.length > 0 && (
          <ul aria-label={t('account.memory.listLabel')} className="flex flex-col gap-2">
            {lines.map((line, i) => (
              <li key={`${i}:${line}`}>
                {editing?.index === i ? (
                  <div className="flex flex-wrap items-center gap-2 rounded-lg p-3 bg-brand/10">
                    <Input
                      aria-label={t('account.memory.editThis')}
                      className="min-w-0 flex-1"
                      value={editing.text}
                      maxLength={maxChars}
                      autoFocus
                      disabled={busy}
                      onChange={(e) => setEditing({ index: i, text: e.target.value })}
                      onKeyDown={(e) => {
                        if (isCommitKey(e.key, e.nativeEvent.isComposing)) void saveEdit();
                        if (e.key === 'Escape') { e.stopPropagation(); setEditing(null); }
                      }}
                    />
                    <Button size="sm" variant="brand" disabled={busy} onClick={() => void saveEdit()}>{t('common.save')}</Button>
                    <Button size="sm" variant="ghost" disabled={busy} onClick={() => setEditing(null)}>{t('common.cancel')}</Button>
                  </div>
                ) : (
                  <Row label={line}>
                    <span className="flex shrink-0 gap-1.5">
                      <Button size="sm" variant="secondary" disabled={busy} aria-label={t('account.memory.editLine', { line })} onClick={() => setEditing({ index: i, text: line })}>{t('common.edit')}</Button>
                      <Button size="sm" variant="outline" className="text-danger hover:bg-hover bg-danger/10" disabled={busy} aria-label={t('account.memory.forgetLine', { line })} onClick={() => setConfirm({ kind: 'forget', index: i })}>{t('account.memory.forget')}</Button>
                    </span>
                  </Row>
                )}
              </li>
            ))}
          </ul>
        )}
        {memory && (
          <form className="flex flex-col gap-2" onSubmit={(e) => { e.preventDefault(); void add(); }}>
            <label className="flex flex-col gap-1.5 text-sm">
              <span className="text-xs text-fg-muted">{t('account.memory.addLabel')}</span>
              <span className="flex gap-2">
                <Input value={adding} maxLength={maxChars} disabled={busy || full} placeholder={t('account.memory.addPlaceholder')} onChange={(e) => setAdding(e.target.value)} />
                <Button type="submit" variant="secondary" disabled={busy || full || !adding.trim()}>{t('account.memory.rememberThis')}</Button>
              </span>
            </label>
            <p className="text-xs text-fg-subtle">{full ? t('account.memory.usedFull', { count: lines.length, max: maxItems }) : t('account.memory.used', { count: lines.length, max: maxItems })}</p>
          </form>
        )}
        {memory && lines.length > 0 && (
          <Button variant="outline" className="self-start text-danger hover:bg-hover bg-danger/10" disabled={busy} onClick={() => setConfirm({ kind: 'clear' })}>{t('account.memory.forgetAll')}</Button>
        )}
        {message && <p role={message.ok ? 'status' : 'alert'} className={message.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>{message.text}</p>}
      </Section>

      <Section title={t('account.memory.projectsTitle')} hint={t('account.memory.projectsHint')}>
        <Row label={t('account.memory.useProjects')} hint={useProject ? t('account.memory.useProjectsOn') : t('account.memory.useProjectsOff')}>
          <Switch aria-label={t('account.memory.useProjects')} checked={useProject} disabled={!memory || busy}
            onCheckedChange={(v) => void write(lines, v, v ? t('account.memory.projectsUsed') : t('account.memory.projectsNotSent'))} />
        </Row>
        {projects === null && !projectsError && <p role="status" className="text-xs text-fg-subtle">{t('account.memory.loadingProjects')}</p>}
        {projectsError && (
          <div className="flex flex-wrap items-center gap-2">
            <p role="alert" className="text-xs text-danger">{t('account.memory.projectsFailed')}</p>
            <Button size="sm" variant="secondary" onClick={loadProjects}>{t('common.tryAgain')}</Button>
          </div>
        )}
        {projects !== null && !projectsError && withProjects.length === 0 && <p className="text-xs text-fg-subtle">{t('account.memory.noProjectLines')}</p>}
        {withProjects.map((p) => (
          <div key={p.id} role="group" aria-label={t('account.memory.projectRemembers', { name: p.name })} className="flex min-w-0 flex-col gap-2 rounded-lg p-3 bg-surface">
            <h4 className="min-w-0 truncate text-sm font-medium text-fg">{p.name}{!useProject && <span className="text-xs font-normal text-fg-subtle"> · {t('account.memory.notBeingSent')}</span>}</h4>
            <ul aria-label={t('account.memory.projectLines', { name: p.name })} className="flex flex-col gap-2">
              {p.memories.map((line, i) => (
                <li key={`${i}:${line}`}>
                  <Row label={line}>
                    <Button size="sm" variant="outline" className="shrink-0 text-danger hover:bg-hover bg-danger/10" disabled={busy} aria-label={t('account.memory.forgetInProject', { name: p.name, line })} onClick={() => setConfirm({ kind: 'project-forget', projectId: p.id, index: i })}>{t('account.memory.forget')}</Button>
                  </Row>
                </li>
              ))}
            </ul>
            <Button size="sm" variant="outline" className="self-start text-danger hover:bg-hover bg-danger/10" disabled={busy} onClick={() => setConfirm({ kind: 'project-clear', projectId: p.id })}>{t('account.memory.clearProject', { name: p.name })}</Button>
          </div>
        ))}
      </Section>

      <p className="text-xs text-fg-subtle">{t('account.memory.footer')}</p>

      <AlertDialog open={!!confirm} onOpenChange={(o) => { if (!o) setConfirm(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{confirm?.kind === 'clear' ? t('account.memory.forgetAllTitle') : confirm?.kind === 'project-clear' ? t('account.memory.clearProjectTitle', { name: confirmProject?.name ?? t('account.memory.thisProject') }) : t('account.memory.forgetLineTitle')}</AlertDialogTitle>
            <AlertDialogDescription>
              {confirm?.kind === 'clear'
                ? t.plural('account.memory.forgetAllBody', lines.length)
                : confirm?.kind === 'project-clear'
                  ? t.plural('account.memory.clearProjectBody', confirmProject?.memories.length ?? 0, { name: confirmProject?.name ?? t('account.memory.thisProjectCap') })
                  : confirm?.kind === 'project-forget'
                    ? t('account.memory.forgetInProjectBody', { line: confirmProject?.memories[confirm.index] ?? '', name: confirmProject?.name ?? t('account.memory.thisProject') })
                    : t('account.memory.forgetLineBody', { line: forgetLine })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={buttonVariants({ variant: 'destructive' })}
              onClick={() => {
                const c = confirm;
                if (!c) return;
                const proj = (c.kind === 'project-forget' || c.kind === 'project-clear') ? (projects ?? []).find((p) => p.id === c.projectId) : undefined;
                if (c.kind === 'project-forget' && proj) void writeProject(proj, proj.memories.filter((_, i) => i !== c.index), t('account.memory.forgotten'));
                else if (c.kind === 'project-clear' && proj) void writeProject(proj, [], t('account.memory.projectForgotAll', { name: proj.name }));
                else if (c.kind === 'clear') void write([], useProject, t('account.memory.allForgotten'));
                else if (c.kind === 'forget') void write(lines.filter((_, i) => i !== c.index), useProject, t('account.memory.forgotten')).then((ok) => { if (ok) setEditing(null); });
              }}
            >
              {confirm?.kind === 'clear' ? t('account.memory.forgetAllAction') : confirm?.kind === 'project-clear' ? t('account.memory.clearIt') : t('account.memory.forget')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
