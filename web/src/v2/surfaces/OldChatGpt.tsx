// The old ChatGPT connection, as a line on the ChatGPT card: what still uses it, one press that moves those projects to the new sign-in, one that
// clears the default for cloud models, and only when nothing points at it any more a way to remove it. Nothing moves by itself.
import { useCallback, useEffect, useState } from 'react';
import { disconnectChatGpt, fetchRoutingMode, saveProjectConfig, saveRoutingMode, type RoutingModeSettings } from '../../shared/api';
import type { Provider } from '../../shared/types';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { Button, buttonVariants } from '../components/ui/button';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '../components/ui/select';
import { useFeature } from '../data/features';
import { useOptionalWorkspace } from '../data/workspace';
import { useT } from '../i18n';
import '../i18n/chat';
import '../i18n/common';
import '../i18n/engine';
import { plainError } from '../lib/errors';
import { CODEX_CLI } from '../lib/model-pick';
import { autoUsesCloud, chatsOn, clearedRouting, cloudOnlyProjects, hybridProjects, isCloudDefault, newModels, oldChatGptRow, projectsOn, targetFor } from '../lib/old-chatgpt';
import type { SignInGives } from '../lib/sign-in-gives';

export function OldChatGpt({ rows, gives, signedIn, onChanged }: { rows: readonly Provider[]; gives: SignInGives | null; signedIn: boolean; onChanged: () => void }) {
  const t = useT();
  const workspace = useOptionalWorkspace();
  const history = useFeature('signInHistory');
  // While the server has not said which way it is switched, only what holds either way.
  const alwaysAlone = history.known && !history.failed && !history.on;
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
  if (!old || !workspace?.loaded) return null;
  const retry = (again: () => void) => (
    <p role="alert" data-old-check-failed="" className="flex flex-wrap items-center gap-2 text-xs text-fg-muted">
      {t('ai.cli.old.checkFailed')}
      <Button size="sm" variant="ghost" className="max-md:min-h-touch" onClick={() => { setConfirm(false); again(); }}>{t('common.tryAgain')}</Button>
    </p>
  );

  const projects = projectsOn(old, workspace.projects);
  const models = newModels(gives?.models ?? null, t('chat.model.standard', { name: 'ChatGPT' }));
  const target = (id: string, model: string | undefined) => picked[id] ?? targetFor({ model }, models);
  const usable = gives?.chat === 'any' || gives?.chat === 'project';
  const ready = projects.every((p) => target(p.id, p.model));
  const chats = chatsOn(old, workspace.chats);
  const read = routing !== 'failed' ? routing : null;
  const isDefault = !!read && isCloudDefault(old, read);
  const usesCloud = isDefault && autoUsesCloud(read!);
  const cloudOnly = isDefault ? cloudOnlyProjects(workspace.projects) : [];
  const hybrid = isDefault && !usesCloud ? hybridProjects(workspace.projects) : [];
  const defaultNote: 'ai.cli.old.defaultClears' | 'ai.cli.old.defaultIdleExcept' | 'ai.cli.old.defaultIdle' = usesCloud
    ? 'ai.cli.old.defaultClears'
    : (cloudOnly.length > 0 || hybrid.length > 0 ? 'ai.cli.old.defaultIdleExcept' : 'ai.cli.old.defaultIdle');
  const nothing = !workspace.error && projects.length === 0 && !!read && !isDefault;

  const move = async () => {
    setBusy(true); setError(''); setConfirm(false);
    const left: string[] = [];
    let why: unknown = null;
    for (const p of projects) {
      try { await saveProjectConfig(p.id, { provider: CODEX_CLI, routing: 'manual', model: target(p.id, p.model) }); } catch (e) { left.push(p.name); why = e; }
    }
    await workspace.refresh().catch(() => undefined);
    if (left.length) setError(t('ai.cli.old.moveFailed', { names: left.join(', '), why: plainError(why, '') }).trim());
    setBusy(false);
  };
  const clearDefault = async () => {
    if (!read) return;
    setBusy(true); setError(''); setConfirm(false);
    try { setRouting(await saveRoutingMode(clearedRouting(read))); } catch (e) { setError(plainError(e, t('ai.cli.old.clearFailed'))); } finally { setBusy(false); }
  };
  /** Another device may have set something to it meanwhile: read once more, and the question is only asked while nothing uses it. */
  const askRemove = async () => {
    setBusy(true); setError('');
    await Promise.all([workspace.refresh(), fetchRoutingMode().then(setRouting, () => setRouting('failed'))]);
    setBusy(false); setConfirm(true);
  };
  const remove = async () => {
    setBusy(true); setError('');
    try { await disconnectChatGpt(); setConfirm(false); onChanged(); } catch (e) { setConfirm(false); setError(plainError(e, t('ai.cli.old.removeFailed'))); } finally { setBusy(false); }
  };

  return (
    <section data-old-chatgpt="" aria-label={t('ai.cli.old.title')} className="flex w-full flex-col gap-2 border-t border-border pt-3">
      <h4 className="text-sm font-medium text-fg">{t('ai.cli.old.title')}</h4>
      {workspace.error ? retry(() => void workspace.refresh()) : (projects.length > 0 || isDefault) && (
        <p data-old-used="" className="max-w-prose text-xs text-fg-muted">
          {projects.length === 0 ? t('ai.cli.old.defaultOnly') : t.plural(isDefault ? 'ai.cli.old.both' : 'ai.cli.old.projects', projects.length)}
        </p>
      )}
      {!workspace.error && projects.length > 0 && (
        <>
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
              {/* Moving takes something away: nothing said over the old connection goes along on the new one (it has no receipt). What is asked afterwards does, once the server sends it. */}
              <p data-old-loses="" className="max-w-prose text-xs text-fg-muted">{t(alwaysAlone ? 'ai.cli.old.moveLoses' : 'ai.cli.old.moveLosesBefore')}{history.on && <> {t('ai.cli.old.moveThen')}</>}</p>
              <Button size="sm" variant="secondary" data-old-move="" className="self-start max-md:min-h-touch" disabled={busy || !ready} onClick={() => void move()}>
                {t.plural('ai.cli.old.move', projects.length)}
              </Button>
            </>
          ) : <p className="max-w-prose text-xs text-fg-muted">{t('ai.cli.old.newFirst')}</p>}
        </>
      )}
      {isDefault && (
        <div data-old-default="" className="flex flex-col gap-2">
          <p className="max-w-prose text-xs text-fg-muted">{t(defaultNote)}</p>
          {hybrid.length > 0 && <p data-old-hybrid="" className="max-w-prose text-xs text-fg-muted">{t.plural('ai.cli.old.hybrid', hybrid.length, { names: hybrid.map((p) => p.name).join(', ') })}</p>}
          {cloudOnly.length > 0 && <p data-old-cloud-only="" className="max-w-prose text-xs text-fg-muted">{t('ai.cli.old.cloudOnly', { names: cloudOnly.map((p) => p.name).join(', ') })}</p>}
          <Button size="sm" variant="secondary" data-old-clear="" className="self-start max-md:min-h-touch" disabled={busy} onClick={() => void clearDefault()}>{t('ai.cli.old.clear')}</Button>
        </div>
      )}
      {!workspace.error && routing === 'failed' && retry(readRouting)}
      {nothing && (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
          <p data-old-unused="" className="min-w-0 flex-1 basis-48 text-xs text-fg-muted">{t('ai.cli.old.unused')}</p>
          <Button size="sm" variant="secondary" data-old-remove="" className="max-md:min-h-touch" disabled={busy} onClick={() => void askRemove()}>{t('ai.cli.old.remove')}</Button>
        </div>
      )}
      {error && <p role="alert" data-old-error="" className="text-xs text-danger">{error}</p>}
      <AlertDialog open={confirm && nothing} onOpenChange={setConfirm}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('ai.cli.old.removeTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{[t('ai.cli.old.removeBase'), t(signedIn ? 'ai.cli.old.removeStays' : 'ai.cli.old.removeNone'), chats > 0 ? t.plural('ai.cli.old.removeChats', chats) : ''].filter(Boolean).join(' ')}</AlertDialogDescription>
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
