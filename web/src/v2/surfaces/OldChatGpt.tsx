// The old ChatGPT connection, as a line on the ChatGPT card: what still uses it, one press that moves those projects to the new sign-in, and only
// when nothing points at it any more a way to remove it. Nothing moves by itself.
import { useCallback, useEffect, useState } from 'react';
import { disconnectChatGpt, fetchRoutingMode, saveProjectConfig, type RoutingModeSettings } from '../../shared/api';
import type { Provider } from '../../shared/types';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { Button, buttonVariants } from '../components/ui/button';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '../components/ui/select';
import { useOptionalWorkspace } from '../data/workspace';
import { useT } from '../i18n';
import '../i18n/chat';
import '../i18n/common';
import '../i18n/engine';
import { plainError } from '../lib/errors';
import { CODEX_CLI } from '../lib/model-pick';
import { chatsOn, isCloudDefault, newModels, oldChatGptRow, projectsOn, targetFor } from '../lib/old-chatgpt';
import type { SignInGives } from '../lib/sign-in-gives';
import { openSettingsPage } from '../shell/settings-nav';

export function OldChatGpt({ rows, gives, onChanged }: { rows: readonly Provider[]; gives: SignInGives | null; onChanged: () => void }) {
  const t = useT();
  const workspace = useOptionalWorkspace();
  const old = oldChatGptRow(rows);
  const oldId = old?.id ?? '';
  const [routing, setRouting] = useState<RoutingModeSettings | 'failed' | null>(null);
  const [picked, setPicked] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [confirm, setConfirm] = useState(false);
  const readRouting = useCallback(() => {
    setRouting(null);
    fetchRoutingMode().then(setRouting, () => setRouting('failed'));
  }, []);
  useEffect(() => { if (oldId) readRouting(); }, [oldId, readRouting]);
  if (!old || !workspace?.loaded || workspace.error) return null;

  const projects = projectsOn(old, workspace.projects);
  const models = newModels(gives?.models ?? null, t('chat.model.standard', { name: 'ChatGPT' }));
  const target = (id: string, model: string | undefined) => picked[id] ?? targetFor({ model }, models);
  const usable = gives?.chat === 'any' || gives?.chat === 'project';
  const ready = projects.every((p) => target(p.id, p.model));
  const chats = chatsOn(old, workspace.chats);

  const move = async () => {
    setBusy(true); setError('');
    const left: string[] = [];
    let why: unknown = null;
    for (const p of projects) {
      try { await saveProjectConfig(p.id, { provider: CODEX_CLI, routing: 'manual', model: target(p.id, p.model) }); } catch (e) { left.push(p.name); why = e; }
    }
    await workspace.refresh().catch(() => undefined);
    if (left.length) setError(t('ai.cli.old.moveFailed', { names: left.join(', '), why: plainError(why, '') }).trim());
    setBusy(false);
  };
  const remove = async () => {
    setBusy(true); setError('');
    try { await disconnectChatGpt(); setConfirm(false); onChanged(); } catch (e) { setConfirm(false); setError(plainError(e, t('ai.cli.old.removeFailed'))); } finally { setBusy(false); }
  };

  return (
    <section data-old-chatgpt="" aria-label={t('ai.cli.old.title')} className="flex w-full flex-col gap-2 border-t border-border pt-3">
      <h4 className="text-sm font-medium text-fg">{t('ai.cli.old.title')}</h4>
      {projects.length > 0 ? (
        <>
          <p data-old-used="" className="max-w-prose text-xs text-fg-muted">{t.plural('ai.cli.old.projects', projects.length)}</p>
          <ul className="flex flex-col divide-y divide-border">
            {projects.map((p) => {
              const to = target(p.id, p.model);
              // Without the new names every project gets the same one, which the sentence below says once.
              const same = to === p.model || !gives?.models;
              return (
                <li key={p.id} data-old-project={p.id} className="flex min-h-touch min-w-0 flex-wrap items-center gap-x-3 gap-y-1 py-1.5 text-sm">
                  <span className="min-w-0 flex-1 basis-32 truncate text-fg">{p.name}</span>
                  {!usable || same
                    ? <span className="min-w-0 truncate text-xs text-fg-muted">{p.model ?? ''}</span>
                    : models.length === 1
                      ? <span className="min-w-0 text-xs text-fg-muted">{t('ai.cli.old.to', { from: p.model ?? '-', to: models[0]!.name })}</span>
                      : (<>
                        {p.model && <span className="min-w-0 truncate text-xs text-fg-muted">{p.model}</span>}
                        <Select value={to || undefined} disabled={busy} onValueChange={(v) => setPicked((cur) => ({ ...cur, [p.id]: v }))}>
                          <SelectTrigger className="w-full max-md:min-h-touch sm:w-56" aria-label={t('ai.cli.old.chooseFor', { project: p.name })}><SelectValue placeholder={t('ai.cli.old.choose')} /></SelectTrigger>
                          <SelectContent>{models.map((m) => <SelectItem key={m.id} value={m.id}>{m.name}</SelectItem>)}</SelectContent>
                        </Select>
                      </>)}
                </li>
              );
            })}
          </ul>
          {usable ? (
            <>
              {!gives?.models && <p className="max-w-prose text-xs text-fg-muted">{t('ai.cli.old.noNames')}</p>}
              <Button size="sm" variant="secondary" data-old-move="" className="self-start max-md:min-h-touch" disabled={busy || !ready} onClick={() => void move()}>
                {t.plural('ai.cli.old.move', projects.length)}
              </Button>
            </>
          ) : <p className="max-w-prose text-xs text-fg-muted">{t('ai.cli.old.newFirst')}</p>}
        </>
      ) : routing === 'failed' ? (
        <p role="alert" className="flex flex-wrap items-center gap-2 text-xs text-fg-muted">
          {t('ai.cli.old.checkFailed')}
          <Button size="sm" variant="ghost" className="max-md:min-h-touch" onClick={readRouting}>{t('common.tryAgain')}</Button>
        </p>
      ) : routing === null ? null : isCloudDefault(old, routing) ? (
        <p data-old-default="" className="flex flex-wrap items-center gap-2 text-xs text-fg-muted">
          {t('ai.cli.old.default')}
          <Button size="sm" variant="secondary" className="max-md:min-h-touch" onClick={() => openSettingsPage('privacy')}>{t('ai.cli.old.openPrivacy')}</Button>
        </p>
      ) : (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
          <p data-old-unused="" className="min-w-0 flex-1 basis-48 text-xs text-fg-muted">{t('ai.cli.old.unused')}</p>
          <Button size="sm" variant="secondary" data-old-remove="" className="max-md:min-h-touch" disabled={busy} onClick={() => setConfirm(true)}>{t('ai.cli.old.remove')}</Button>
        </div>
      )}
      {error && <p role="alert" data-old-error="" className="text-xs text-danger">{error}</p>}
      <AlertDialog open={confirm} onOpenChange={setConfirm}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('ai.cli.old.removeTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{chats > 0 ? t.plural('ai.cli.old.removeBodyChats', chats) : t('ai.cli.old.removeBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction data-old-remove-yes="" className={buttonVariants({ variant: 'destructive' })} disabled={busy} onClick={(e) => { e.preventDefault(); void remove(); }}>{t('ai.cli.old.remove')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
