import { FileText, Image as ImageIcon, X } from 'lucide-react';
import { Button } from './ui/button';
import { cn } from '../lib/utils';
import { looksLikeImage, removeHint, type Attached } from '../lib/chat-attach';
import '../i18n/chat';
import { useT } from '../i18n';

/** The files on a message. In the composer each chip can be taken off; on a sent message they are plain names. */
export function AttachmentChips({ names, label, className }: { names: readonly string[]; label?: string; className?: string }) {
  const t = useT();
  if (!names.length) return null;
  return (
    <ul aria-label={label ?? t('chat.attach.attachedFiles')} className={cn('flex flex-wrap justify-end gap-1.5', className)}>
      {names.map((name) => {
        const Icon = looksLikeImage({ name }) ? ImageIcon : FileText;
        return (
          <li key={name} className="inline-flex max-w-64 items-center gap-1.5 rounded-full bg-surface px-2.5 py-1 text-xs text-fg-muted">
            <Icon className="size-3.5 shrink-0" strokeWidth={1.75} />
            <span className="truncate" title={name}>{name}</span>
          </li>
        );
      })}
    </ul>
  );
}

/** The composer's chips for the files waiting to go with the next message, each with a remove button. */
export function ComposerChips({ items, inProject, disabled, onRemove }: { items: readonly Attached[]; inProject: boolean; disabled?: boolean; onRemove: (name: string) => void }) {
  const t = useT();
  if (!items.length) return null;
  return (
    <ul aria-label={t('chat.attach.filesOnMessage')} className="mb-1 flex flex-wrap items-center gap-2.5 phone:gap-y-5">
      {items.map((a) => {
        if (a.image && a.previewUrl) {
          return (
            <li key={a.name} data-testid="composer-image-thumb" className="relative inline-flex size-14 shrink-0 rounded-lg bg-surface shadow-raised">
              <img src={a.previewUrl} alt={a.name} title={a.name} className="size-full rounded-lg object-cover" />
              <span className="absolute right-1 top-1">
                <Button
                  variant="ghost"
                  size="chip"
                  disabled={disabled}
                  aria-label={removeHint(inProject, a.name)}
                  className="size-5 rounded-full bg-surface/95 text-fg shadow-raised hover:bg-surface"
                  onClick={() => onRemove(a.name)}
                >
                  <X className="size-3" />
                </Button>
              </span>
            </li>
          );
        }
        const Icon = a.image ? ImageIcon : FileText;
        return (
          <li key={a.name} className="inline-flex max-w-64 items-center gap-1 rounded-full bg-surface py-0.5 pl-2.5 pr-0.5 text-xs text-fg">
            <Icon className="size-3.5 shrink-0 text-fg-subtle" strokeWidth={1.75} />
            <span className="truncate" title={a.name}>{a.name}</span>
            <Button variant="ghost" size="chip" disabled={disabled} aria-label={removeHint(inProject, a.name)} onClick={() => onRemove(a.name)}><X className="size-3" /></Button>
          </li>
        );
      })}
    </ul>
  );
}
