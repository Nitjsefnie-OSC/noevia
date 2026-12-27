import { useRef, useState, type FormEvent, type KeyboardEvent } from 'react';
import { FolderPlus } from 'lucide-react';
import { createStorageFolder } from '../../shared/api';
import { Button } from './ui/button';
import { Input } from './ui/input';
import { storageProblem, validateFolderName } from '../lib/connections-model';
import '../i18n/common';
import '../i18n/account';
import { useT } from '../i18n';

export interface CreatedFolderInfo {
  path: string;
  name: string;
  existed: boolean;
}

/** Inline "New folder" control shared by storage folder pickers (POST /api/integrations/storage/folder, MKCOL only).
 *  Escape cancels only this input and never closes a parent dialog. Nothing is overwritten or deleted in storage. */
export function NewFolderControl({
  parentPath,
  disabled = false,
  onCreated,
  onOpenChange,
}: {
  parentPath: string;
  disabled?: boolean;
  onCreated: (result: CreatedFolderInfo) => void | Promise<void>;
  onOpenChange?: (open: boolean) => void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState('');
  const submitting = useRef(false);
  const opener = useRef<HTMLButtonElement>(null);

  const setExpanded = (next: boolean) => {
    setOpen(next);
    onOpenChange?.(next);
  };

  const close = () => {
    setExpanded(false);
    setDraft('');
    setProblem('');
    queueMicrotask(() => opener.current?.focus());
  };

  const submit = async (e?: FormEvent) => {
    e?.preventDefault();
    if (disabled || busy || submitting.current) return;
    const check = validateFolderName(draft, parentPath);
    if (check) { setProblem(check); return; }
    const trimmed = draft.trim();
    const targetPath = parentPath ? `${parentPath}/${trimmed}` : trimmed;
    submitting.current = true;
    setBusy(true);
    setProblem('');
    try {
      const made = await createStorageFolder(targetPath);
      const createdName = made.path.split('/').filter(Boolean).pop() || trimmed;
      setExpanded(false);
      setDraft('');
      await onCreated({ path: made.path, name: createdName, existed: made.existed === true });
      queueMicrotask(() => opener.current?.focus());
    } catch (err) {
      setProblem(storageProblem(err, 'createFolder'));
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      e.nativeEvent.stopImmediatePropagation();
      if (!busy) close();
    }
  };

  if (!open) {
    return (
      <Button
        ref={opener}
        type="button"
        variant="outline"
        size="sm"
        className="phone:min-h-touch"
        data-new-folder-open=""
        disabled={disabled}
        onClick={() => { setProblem(''); setExpanded(true); }}
      >
        <FolderPlus className="size-4 shrink-0" aria-hidden strokeWidth={1.75} />
        {t('account.storage.newFolder')}
      </Button>
    );
  }

  return (
    <form data-new-folder-form="" className="flex w-full min-w-0 flex-col gap-2 rounded-md bg-field p-2.5" onSubmit={(e) => void submit(e)}>
      <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
        <span>{t('account.storage.newFolderLabel')}</span>
        <Input
          data-new-folder-input=""
          className="min-w-0 phone:min-h-touch"
          autoFocus
          autoCapitalize="none"
          spellCheck={false}
          maxLength={210}
          disabled={busy}
          placeholder={t('account.storage.newFolderPlaceholder')}
          value={draft}
          onChange={(e) => { setDraft(e.target.value); if (problem) setProblem(''); }}
          onKeyDown={onKeyDown}
        />
      </label>
      <div className="flex flex-wrap items-center gap-2">
        <Button type="submit" variant="brand" size="sm" className="phone:min-h-touch" data-new-folder-submit="" disabled={busy || !draft.trim()}>
          {busy ? t('account.storage.newFolderCreating') : t('account.storage.newFolderCreate')}
        </Button>
        <Button type="button" variant="outline" size="sm" className="phone:min-h-touch" data-new-folder-cancel="" disabled={busy} onClick={close}>
          {t('common.cancel')}
        </Button>
      </div>
      {problem && <p role="alert" data-new-folder-error="" className="text-xs text-danger wrap-anywhere">{problem}</p>}
    </form>
  );
}
