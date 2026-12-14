import { useCallback, useEffect, useRef, useState } from 'react';
import { Check, Tag, X } from 'lucide-react';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { suggestDiaryTags } from '../data/diary-api';
import type { TagSuggestion } from '../lib/diary-tag-suggest';
import { useT } from '../i18n';
import '../i18n/diary';
import '../i18n/common';

type Phase = { name: 'idle' } | { name: 'loading' } | { name: 'ready'; items: TagSuggestion[] } | { name: 'error'; message: string };

/**
 * Tag suggestions for the open Diary file. Nothing runs until the person asks: "Suggest tags" reads the SAVED file on the server
 * (no model, nothing leaves the server) and lists tags the file's own words point at. "Add" puts the tag into the editor text
 * (the file is saved the usual way, so nothing is written behind the person's back); "Dismiss" drops the suggestion for this
 * visit. An empty answer and a failed answer are each said plainly, and a failed one can be tried again.
 */
export function DiaryTagSuggestions({ path, dirty, busy, onApply }: { path: string; dirty: boolean; busy: boolean; onApply: (tag: string) => void }) {
  const t = useT();
  const [phase, setPhase] = useState<Phase>({ name: 'idle' });
  const [note, setNote] = useState('');
  const abort = useRef<AbortController | null>(null);
  useEffect(() => { abort.current?.abort(); abort.current = null; setPhase({ name: 'idle' }); setNote(''); }, [path]);
  useEffect(() => () => { abort.current?.abort(); }, []);

  const ask = useCallback(async () => {
    abort.current?.abort();
    const mine = new AbortController();
    abort.current = mine;
    setPhase({ name: 'loading' }); setNote('');
    try {
      const items = await suggestDiaryTags(path, mine.signal);
      if (!mine.signal.aborted) setPhase({ name: 'ready', items });
    } catch (e) {
      if (!mine.signal.aborted) setPhase({ name: 'error', message: plainError(e, t('diary.tags.failed')) });
    }
  }, [path, t]);

  const drop = (tag: string) => setPhase((p) => (p.name === 'ready' ? { name: 'ready', items: p.items.filter((i) => i.tag !== tag) } : p));
  const accept = (tag: string) => { onApply(tag); drop(tag); setNote(t('diary.tags.added', { tag })); };
  const dismiss = (tag: string) => { drop(tag); setNote(t('diary.tags.dismissed', { tag })); };

  return (
    <section aria-label={t('diary.tags.title')} data-diary-tag-suggestions className="flex flex-col gap-2 border-t border-border pt-3">
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="outline" size="sm" disabled={busy || phase.name === 'loading'} onClick={() => void ask()}>
          <Tag aria-hidden className="size-4" />{phase.name === 'ready' || phase.name === 'error' ? t('diary.tags.again') : t('diary.tags.suggest')}
        </Button>
        <span className="text-xs text-fg-subtle">{t('diary.tags.basis')}</span>
      </div>
      {dirty && phase.name !== 'idle' && <p className="text-xs text-fg-subtle">{t('diary.tags.savedOnly')}</p>}
      {phase.name === 'loading' && <p role="status" className="text-sm text-fg-subtle">{t('diary.tags.loading')}</p>}
      {phase.name === 'error' && (
        <div role="alert" className="flex flex-col items-start gap-2 text-sm text-danger">
          <p>{phase.message}</p>
        </div>
      )}
      {phase.name === 'ready' && phase.items.length === 0 && <p role="status" data-diary-tags-empty className="text-sm text-fg-muted">{t(note ? 'diary.tags.allHandled' : 'diary.tags.empty')}</p>}
      {phase.name === 'ready' && phase.items.length > 0 && (
        <ul className="flex flex-wrap gap-2" aria-label={t('diary.tags.listLabel')}>
          {phase.items.map(({ tag }) => (
            <li key={tag} data-diary-tag-suggestion={tag} className="flex items-center gap-1 rounded-full bg-field py-0.5 pl-3 pr-1 text-sm text-fg">
              <span>#{tag}</span>
              <Button variant="ghost" size="sm" className="min-h-touch min-w-touch" aria-label={t('diary.tags.add', { tag })} disabled={busy} onClick={() => accept(tag)}><Check aria-hidden className="size-4" /></Button>
              <Button variant="ghost" size="sm" className="min-h-touch min-w-touch" aria-label={t('diary.tags.dismiss', { tag })} onClick={() => dismiss(tag)}><X aria-hidden className="size-4" /></Button>
            </li>
          ))}
        </ul>
      )}
      <p role="status" aria-live="polite" className="text-xs text-fg-subtle">{note}</p>
    </section>
  );
}
