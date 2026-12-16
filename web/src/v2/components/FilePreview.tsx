import { useEffect, useState } from 'react';
import { Check } from 'lucide-react';
import { getJson } from '../../shared/api';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { plainError } from '../lib/errors';
import type { FileRow } from '../lib/projects-model';
import { Button } from './ui/button';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from './ui/dialog';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

/** The most of one file the dialog draws: a long file is cut, with a note, so the page stays usable. */
export const PREVIEW_CHARS = 100_000;

/** A file has something to show when it is a picture, or its text was read. */
export function canPreview(row: FileRow): boolean {
  return !!row.imageSrc || (row.kind === 'file' && !row.unreadable);
}

/** Blank and comment-only lines before the first words: drawn, they are an empty gap above the first heading. */
const LEADING_BLANK = /^(?:[ \t]*(?:<!--[^]*?-->[ \t]*)*\r?\n)+/;

type State = { text: string } | { error: string } | null;

function TextBody({ projectId, row }: { projectId: string; row: FileRow }) {
  const t = useT();
  const [state, setState] = useState<State>(null);
  const [attempt, setAttempt] = useState(0);
  // Markdown hides HTML comments, so a file can look empty when drawn; the source can be asked for.
  const [source, setSource] = useState(false);
  useEffect(() => {
    let live = true;
    setState(null);
    getJson<{ content?: string }>(`/api/projects/${encodeURIComponent(projectId)}/sources/text?name=${encodeURIComponent(row.path)}`)
      .then((r) => { if (live) setState({ text: typeof r.content === 'string' ? r.content : '' }); })
      .catch((e) => { if (live) setState({ error: plainError(e, t('projects.files.previewFailed')) }); });
    return () => { live = false; };
  }, [projectId, row.path, attempt]);

  if (!state) return <p role="status" className="text-sm text-fg-muted">{t('common.loading')}</p>;
  if ('error' in state) {
    return (
      <div className="flex flex-col items-start gap-2">
        <p role="alert" className="text-sm text-danger">{state.error}</p>
        <Button size="sm" variant="secondary" onClick={() => setAttempt((n) => n + 1)}>{t('common.tryAgain')}</Button>
      </div>
    );
  }
  if (!state.text.trim()) return <p className="text-sm text-fg-muted">{t('projects.files.previewEmpty')}</p>;
  const cut = state.text.length > PREVIEW_CHARS;
  const shown = cut ? state.text.slice(0, PREVIEW_CHARS) : state.text;
  const markdown = /\.(md|markdown)$/i.test(row.path);
  // Markdown that is only comments draws as nothing: show what is written instead, with nothing to toggle.
  const blank = markdown && !shown.replace(/<!--[^]*?-->/g, '').trim();
  return (
    <>
      {markdown && !blank && (
        <Button size="sm" variant="secondary" className="self-start phone:min-h-touch" aria-pressed={source} onClick={() => setSource((v) => !v)}>
          {source && <Check aria-hidden="true" />}
          {t('projects.files.previewSource')}
        </Button>
      )}
      <div tabIndex={0} role="region" aria-label={t('projects.files.preview', { label: row.label })} data-preview-text="" className="max-h-preview-text min-w-0 overflow-auto rounded-md bg-field px-3 py-2 text-sm">
        {markdown && !source && !blank
          ? <MarkdownPreview text={shown.replace(LEADING_BLANK, '')} />
          : <pre className="whitespace-pre-wrap break-words font-mono text-xs">{shown}</pre>}
      </div>
      {cut && <p className="text-xs text-fg-muted">{t('projects.files.previewCut')}</p>}
    </>
  );
}

/** #4069: what is in a project file, without downloading it. */
export function FilePreview({ projectId, row, onClose }: { projectId: string; row: FileRow | null; onClose: () => void }) {
  const t = useT();
  return (
    <Dialog open={!!row} onOpenChange={(o) => { if (!o) onClose(); }}>
      <DialogContent aria-describedby={undefined} className="max-h-dvh overflow-y-auto sm:max-w-2xl [@media(max-height:480px)]:gap-2 [@media(max-height:480px)]:p-4 [@media(max-height:480px)]:[&>[data-slot=dialog-close]]:top-1">
        <DialogHeader>
          <DialogTitle className="break-words pr-8 [@media(max-height:480px)]:text-base">{row?.label}</DialogTitle>
        </DialogHeader>
        {row && (row.imageSrc
          ? <img src={row.imageSrc} alt={t('projects.files.preview', { label: row.label })} className="max-h-preview-image w-full rounded-md bg-field object-contain" />
          : <TextBody key={row.key} projectId={projectId} row={row} />)}
      </DialogContent>
    </Dialog>
  );
}
