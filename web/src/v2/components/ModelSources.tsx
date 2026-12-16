import { useEffect, useState } from 'react';
import { Check } from 'lucide-react';
import { fetchChatGptModels, refreshChatGptModels } from '../../shared/api';
import { refreshOutcome } from '../../shared/useRefreshNote';
import type { InstalledModel, Project } from '../../shared/types';
import { modelDisplayName } from '../../shared/model-display-name';
import { cn } from '../lib/utils';
import { Button } from './ui/button';
import { Input } from './ui/input';
import { PICK_WORDS, refreshWords, type ModelSource } from '../lib/model-pick';
import type { MachineModel } from '../../shared/api';
import '../i18n/chat';
import { useT } from '../i18n';

// C13 pieces of the model picker that only a project chat has: the provider (this server or a cloud service), the hosted model's name or the ChatGPT account's
// own list, models served by other machines, and the Standard/Long context choice. Each saves through the project's own settings (the parent's `save`),
// the same fields classic's model popup writes: { provider }, { routing: 'manual', model }, { contextProfile }.

const row = 'flex items-start gap-3 rounded-md px-2 py-2 text-left hover:bg-hover disabled:hover:bg-transparent';

/** A hosted service has no list to show: the model is the name its documentation gives. */
export function HostedModel({ project = null, selectedModel, busy, onSet }: { project?: Project | null; selectedModel?: string | null; busy: boolean; onSet: (model: string) => void }) {
  const t = useT();
  const [name, setName] = useState('');
  const current = selectedModel !== undefined ? selectedModel : project?.model ?? null;
  return (
    <form className="flex flex-col gap-1.5 px-2 pb-2" onSubmit={(e) => { e.preventDefault(); if (name.trim()) onSet(name.trim()); }}>
      <label className="flex flex-col gap-1 text-xs text-fg-subtle"><span>{PICK_WORDS.modelId}</span><Input value={name} onChange={(e) => setName(e.target.value)} placeholder="gpt-5.4" autoCapitalize="none" spellCheck={false} /></label>
      <span className="text-xs text-fg-subtle">{current ? t('chat.model.nowUsing', { model: current }) : t('chat.model.noneChosen')} {PICK_WORDS.modelIdHint}</span>
      <Button type="submit" size="sm" variant="brand" className="self-start" disabled={!name.trim() || busy}>{PICK_WORDS.set}</Button>
    </form>
  );
}

/** The ChatGPT account's own models, asked for only while that provider is the chosen one; a refresh is one explicit press. */
export function AccountModels({ project = null, selectedModel, busy, onPick }: { project?: Project | null; selectedModel?: string | null; busy: boolean; onPick: (model: string) => void }) {
  const t = useT();
  const [models, setModels] = useState<string[] | null>(null);
  const [note, setNote] = useState('');
  const [refreshing, setRefreshing] = useState(false);
  const current = selectedModel !== undefined ? selectedModel : project?.model ?? null;
  useEffect(() => {
    let live = true;
    fetchChatGptModels().then((r) => { if (live) setModels(Array.isArray(r.models) ? r.models : []); }).catch(() => { if (live) setModels([]); });
    return () => { live = false; };
  }, []);
  const refresh = async () => {
    setRefreshing(true); setNote('');
    try {
      const r = await refreshChatGptModels();
      if (r.models.length) setModels(r.models);
      setNote(refreshWords(refreshOutcome(r)));
    } catch { setNote(refreshWords('failed')); } finally { setRefreshing(false); }
  };
  if (models === null) return <span role="status" className="px-2 py-2 text-xs text-fg-subtle">{t('chat.model.loadingAccount')}</span>;
  if (models.length === 0) return <><p role="status" className="px-2 py-1 text-xs text-fg-subtle">{PICK_WORDS.accountLoadFailed}</p><HostedModel project={project} selectedModel={current} busy={busy} onSet={onPick} /></>;
  return (
    <div className="flex flex-col">
      {models.map((id) => (
        <button key={id} type="button" disabled={busy} aria-pressed={current === id} onClick={() => onPick(id)} className={row}>
          <span className="min-w-0 flex-1 truncate text-sm text-fg">{id}</span>
          {current === id && <Check className="mt-0.5 size-4 text-brand" />}
        </button>
      ))}
      <div className="flex flex-wrap items-center gap-2 px-2 pt-1">
        <Button size="sm" variant="outline" disabled={refreshing || busy} onClick={() => void refresh()}>{refreshing ? t('chat.model.refreshing') : t('chat.model.refresh')}</Button>
        <span role="status" aria-live="polite" className="min-w-0 text-xs text-fg-subtle">{note}</span>
      </div>
    </div>
  );
}

/** Models another machine serves, after this server's own, each labelled with its machine. */
export function MachineModelRows({ rows, project, busy, onPick }: { rows: MachineModel[]; project: Project; busy: boolean; onPick: (model: string) => void }) {
  const t = useT();
  if (rows.length === 0) return null;
  return (
    <>
      <div className="px-2 pt-2 pb-1 text-xs text-fg-subtle">{PICK_WORDS.machine}</div>
      {rows.map((m) => (
        <button key={m.model} type="button" disabled={busy} aria-pressed={project.model === m.model} data-machine-model onClick={() => onPick(m.model)} className={row}>
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm text-fg">{modelDisplayName(m.model)}</span>
            <span className="block text-xs text-fg-subtle">{t('chat.model.runsOn', { machine: m.machine.name })}</span>
          </span>
          {project.model === m.model && <Check className="mt-0.5 size-4 text-brand" />}
        </button>
      ))}
    </>
  );
}

/** Standard or Long: the model as tuned, or its long-context version. */
export function ContextChoice({ project, auto, busy, onPick }: { project: Project; auto: boolean; busy: boolean; onPick: (v: 'low' | 'high') => void }) {
  useT();
  const value: 'low' | 'high' = project.contextProfile === 'high' ? 'high' : 'low';
  return (
    <div className="flex flex-col gap-1.5 px-2 py-2">
      <span className="text-xs text-fg-subtle">{PICK_WORDS.context}</span>
      <span role="radiogroup" aria-label={PICK_WORDS.context} className="inline-flex self-start rounded-md p-0.5 text-sm bg-field">
        {([['low', PICK_WORDS.contextLow], ['high', PICK_WORDS.contextHigh]] as const).map(([id, label]) => (
          <button key={id} type="button" role="radio" aria-checked={value === id} disabled={busy} onClick={() => value !== id && onPick(id)}
            className={cn('h-7 rounded-sm px-3 disabled:opacity-50', value === id ? 'bg-selected text-fg' : 'text-fg-muted hover:text-fg')}>{label}</button>
        ))}
      </span>
      <span className="text-xs text-fg-subtle">{auto ? PICK_WORDS.contextHintAuto : PICK_WORDS.contextHint}</span>
    </div>
  );
}

export type { ModelSource, InstalledModel };
