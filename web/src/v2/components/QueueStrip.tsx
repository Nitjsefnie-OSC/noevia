import { useEffect, useRef, useState } from 'react';
import { ArrowDown, ArrowUp, Check, CornerDownRight, Pencil, X } from 'lucide-react';
import type { SessionQueueItem } from '../data/steer-queue-api';
import { useT } from '../i18n';
import '../i18n/chat';
import { composerKeyAction, useAccountPreferences } from '../../shared/user-preferences';
import { staggerStyle } from '../lib/motion';
import { Button } from './ui/button';
import { Textarea } from './ui/textarea';

export interface QueueStripProps {
  enabled: boolean;
  chatKey?: string;
  items: SessionQueueItem[];
  paused: boolean;
  busyWaiting?: boolean;
  streaming: boolean;
  busy: boolean;
  status: string | null;
  error: string | null;
  onEditingChange?: (editing: boolean) => void;
  onFocusComposer?: () => void;
  onStopWaiting?: () => void;
  onEdit: (itemId: string, text: string) => Promise<boolean> | boolean;
  onMove: (itemId: string, delta: -1 | 1) => Promise<boolean> | boolean;
  onPromote: (itemId: string) => Promise<boolean> | boolean;
  onRemove: (itemId: string) => Promise<boolean> | boolean;
  onClear: () => Promise<boolean> | boolean;
  onDrainNext: () => Promise<boolean> | boolean;
}

/** Editable strip of queued follow-up prompts rendered above the active chat composer when `steerQueue` is enabled. */
export function QueueStrip({
  enabled,
  chatKey = '',
  items,
  paused,
  busyWaiting = false,
  streaming,
  busy,
  status,
  error,
  onEditingChange,
  onFocusComposer,
  onStopWaiting,
  onEdit,
  onMove,
  onPromote,
  onRemove,
  onClear,
  onDrainNext,
}: QueueStripProps) {
  const t = useT();
  const { sendKey } = useAccountPreferences();
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editText, setEditText] = useState('');
  const editInputRef = useRef<HTMLTextAreaElement>(null);
  const promoteBtnRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const editBtnRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const removeBtnRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const pendingFocusRef = useRef<{ kind: 'edit' | 'remove' | 'promote'; id: string } | { kind: 'composer' } | null>(null);
  const focusInsideRef = useRef(false);
  const prevItemCountRef = useRef(items.length);
  const prevChatKeyRef = useRef(chatKey);

  // Reset local editor cleanly on chat switch or unmount so another chat never inherits an open editor.
  useEffect(() => {
    if (prevChatKeyRef.current !== chatKey) {
      prevChatKeyRef.current = chatKey;
      setEditingId(null);
      setEditText('');
      pendingFocusRef.current = null;
      onEditingChange?.(false);
    }
  }, [chatKey, onEditingChange]);

  useEffect(() => () => {
    onEditingChange?.(false);
  }, [onEditingChange]);

  useEffect(() => {
    if (editingId && !items.some((item) => item.id === editingId)) {
      setEditingId(null);
      setEditText('');
      onEditingChange?.(false);
    }
  }, [editingId, items, onEditingChange]);

  useEffect(() => {
    const field = editInputRef.current;
    if (editingId && field) {
      field.focus();
      field.setSelectionRange(field.value.length, field.value.length);
    }
  }, [editingId]);

  useEffect(() => {
    const prevCount = prevItemCountRef.current;
    prevItemCountRef.current = items.length;
    const pending = pendingFocusRef.current;
    if (pending) {
      if (pending.kind === 'composer') {
        pendingFocusRef.current = null;
        onFocusComposer?.();
        return;
      }
      const map = pending.kind === 'edit'
        ? editBtnRefs.current
        : pending.kind === 'promote'
          ? promoteBtnRefs.current
          : removeBtnRefs.current;
      const target = map.get(pending.id) ?? editBtnRefs.current.get(pending.id);
      if (target) {
        pendingFocusRef.current = null;
        target.focus();
        return;
      }
      if (items.length === 0) {
        pendingFocusRef.current = null;
        onFocusComposer?.();
        return;
      }
    }
    // Recover focus cleanly if an item was removed by auto-drain while focus lived inside the strip.
    if (prevCount > items.length && focusInsideRef.current) {
      const activeEl = typeof document !== 'undefined' ? document.activeElement : null;
      const droppedToBody = !activeEl || activeEl === document.body;
      if (droppedToBody) {
        if (items.length > 0) {
          const fallback = promoteBtnRefs.current.get(items[0].id) ?? editBtnRefs.current.get(items[0].id);
          fallback?.focus();
        } else {
          focusInsideRef.current = false;
          onFocusComposer?.();
        }
      }
    }
  }, [editingId, items, onFocusComposer]);

  if (!enabled || (items.length === 0 && !status && !error)) {
    return null;
  }

  const startEdit = (item: SessionQueueItem) => {
    if (busyWaiting) onStopWaiting?.();
    setEditingId(item.id);
    setEditText(item.text);
    onEditingChange?.(true);
  };

  const cancelEdit = (itemId: string) => {
    pendingFocusRef.current = { kind: 'edit', id: itemId };
    setEditingId(null);
    setEditText('');
    onEditingChange?.(false);
  };

  const saveEdit = async (itemId: string) => {
    const trimmed = editText.trim();
    if (!trimmed || busy) return;
    pendingFocusRef.current = { kind: 'edit', id: itemId };
    const ok = await onEdit(itemId, trimmed);
    if (ok) {
      setEditingId(null);
      setEditText('');
      onEditingChange?.(false);
    } else {
      pendingFocusRef.current = null;
    }
  };

  const handleRemove = async (idx: number, itemId: string) => {
    const nextFocusId = items[idx + 1]?.id ?? items[idx - 1]?.id ?? null;
    pendingFocusRef.current = nextFocusId ? { kind: 'remove', id: nextFocusId } : { kind: 'composer' };
    const ok = await onRemove(itemId);
    if (!ok) {
      pendingFocusRef.current = null;
    }
  };

  const handlePromote = async (idx: number, itemId: string) => {
    const nextFocusId = items[idx + 1]?.id ?? items[idx - 1]?.id ?? null;
    pendingFocusRef.current = nextFocusId ? { kind: 'promote', id: nextFocusId } : { kind: 'composer' };
    const ok = await onPromote(itemId);
    if (!ok) {
      pendingFocusRef.current = null;
    }
  };

  const handleClear = async () => {
    pendingFocusRef.current = { kind: 'composer' };
    const ok = await onClear();
    if (!ok) {
      pendingFocusRef.current = null;
    }
  };

  const handleDrainNext = async () => {
    const nextFocusId = items[1]?.id ?? null;
    pendingFocusRef.current = nextFocusId ? { kind: 'promote', id: nextFocusId } : { kind: 'composer' };
    const ok = await onDrainNext();
    if (!ok) {
      pendingFocusRef.current = null;
    }
  };

  return (
    <section
      aria-label={t('chat.queue.region')}
      data-queue-strip="true"
      data-queue-waiting={busyWaiting ? 'busy' : undefined}
      onFocusCapture={() => { focusInsideRef.current = true; }}
      onBlurCapture={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
          focusInsideRef.current = false;
        }
      }}
      className="mx-3 flex flex-col gap-2 rounded-t-lg bg-surface px-3 py-2 text-xs text-fg"
    >
      {items.length > 0 && (
        <>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="font-medium text-fg-muted">
              {paused ? t('chat.queue.pausedCount', { count: items.length }) : t('chat.queue.count', { count: items.length })}
            </span>
            <div className="flex flex-wrap items-center gap-1">
              {busyWaiting && onStopWaiting && (
                <Button type="button" variant="secondary" size="sm" className="phone:min-h-touch" onClick={onStopWaiting}>
                  {t('chat.queue.stopWaiting')}
                </Button>
              )}
              {!streaming && !busyWaiting && items.length > 0 && (
                <Button type="button" variant="secondary" size="sm" onClick={() => void handleDrainNext()} disabled={busy || editingId !== null}>
                  {t('chat.queue.sendNext')}
                </Button>
              )}
              {items.length > 1 && (
                <Button type="button" variant="ghost" size="sm" onClick={() => void handleClear()} disabled={busy && !busyWaiting}>
                  {t('chat.queue.clear')}
                </Button>
              )}
            </div>
          </div>
          <ol className="flex flex-col gap-1.5">
            {items.map((item, idx) => {
              const isEditing = editingId === item.id;
              const n = idx + 1;
              const promoteLabel = t('chat.queue.sendNow', { n });
              return (
                <li
                  key={item.id}
                  data-queue-item={item.id}
                  style={staggerStyle(idx)}
                  className="nv-list-item flex flex-col gap-1.5 rounded-md bg-elevated px-2.5 py-1.5 sm:flex-row sm:items-center sm:gap-2"
                >
                  {isEditing ? (
                    <>
                      {/* A textarea, not a text input: an input silently drops every line break of the queued message. */}
                      <Textarea
                        ref={editInputRef}
                        value={editText}
                        rows={Math.min(6, editText.split('\n').length)}
                        onChange={(e) => setEditText(e.target.value)}
                        onKeyDown={(e) => {
                          // The same keys as the message box: the account's send key saves, Shift+Enter adds a line.
                          if (composerKeyAction({ key: e.key, shiftKey: e.shiftKey, metaKey: e.metaKey, ctrlKey: e.ctrlKey, isComposing: e.nativeEvent.isComposing }, sendKey) === 'send') {
                            e.preventDefault();
                            void saveEdit(item.id);
                          } else if (e.key === 'Escape') {
                            e.preventDefault();
                            cancelEdit(item.id);
                          }
                        }}
                        aria-label={t('chat.queue.editInput', { n })}
                        className="min-w-0 flex-1 min-h-9 max-h-40 overflow-y-auto phone:min-h-touch rounded-md bg-field px-2.5 py-1.5 text-base md:text-sm text-fg focus-visible:ring-2 focus-visible:ring-ring"
                      />
                      <div className="flex shrink-0 items-center justify-end gap-1">
                        <Button
                          type="button"
                          variant="brand"
                          size="sm"
                          disabled={busy || !editText.trim()}
                          onClick={() => void saveEdit(item.id)}
                        >
                          <Check strokeWidth={2} />
                          <span>{t('chat.queue.save')}</span>
                        </Button>
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          disabled={busy}
                          onClick={() => cancelEdit(item.id)}
                        >
                          {t('chat.queue.cancel')}
                        </Button>
                      </div>
                    </>
                  ) : (
                    <>
                      <div className="flex min-w-0 flex-1 items-start gap-1.5">
                        <span className="shrink-0 pt-0.5 font-medium text-fg-subtle">{n}.</span>
                        <span className="min-w-0 flex-1 whitespace-pre-wrap break-words line-clamp-2 text-sm text-fg">{item.text}</span>
                      </div>
                      <div className="flex shrink-0 flex-wrap items-center justify-end gap-0.5">
                        {items.length > 1 && (
                          <>
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon-sm"
                              aria-label={t('chat.queue.moveUp', { n })}
                              disabled={busy || idx === 0}
                              onClick={() => void onMove(item.id, -1)}
                            >
                              <ArrowUp strokeWidth={1.75} />
                            </Button>
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon-sm"
                              aria-label={t('chat.queue.moveDown', { n })}
                              disabled={busy || idx === items.length - 1}
                              onClick={() => void onMove(item.id, 1)}
                            >
                              <ArrowDown strokeWidth={1.75} />
                            </Button>
                          </>
                        )}
                        {!(busyWaiting && idx === 0) && (
                          <Button
                            ref={(el) => {
                              if (el) promoteBtnRefs.current.set(item.id, el);
                              else promoteBtnRefs.current.delete(item.id);
                            }}
                            type="button"
                            variant="ghost"
                            size="icon-sm"
                            aria-label={promoteLabel}
                            title={streaming ? t('chat.steer.hintPlain') : undefined}
                            disabled={busy}
                            onClick={() => void handlePromote(idx, item.id)}
                          >
                            <CornerDownRight strokeWidth={1.75} />
                          </Button>
                        )}
                        <Button
                          ref={(el) => {
                            if (el) editBtnRefs.current.set(item.id, el);
                            else editBtnRefs.current.delete(item.id);
                          }}
                          type="button"
                          variant="ghost"
                          size="icon-sm"
                          aria-label={t('chat.queue.edit', { n })}
                          disabled={busy || editingId !== null}
                          onClick={() => startEdit(item)}
                        >
                          <Pencil strokeWidth={1.75} />
                        </Button>
                        <Button
                          ref={(el) => {
                            if (el) removeBtnRefs.current.set(item.id, el);
                            else removeBtnRefs.current.delete(item.id);
                          }}
                          type="button"
                          variant="ghost"
                          size="icon-sm"
                          aria-label={t('chat.queue.remove', { n })}
                          disabled={busy && !busyWaiting}
                          onClick={() => void handleRemove(idx, item.id)}
                        >
                          <X strokeWidth={1.75} />
                        </Button>
                      </div>
                    </>
                  )}
                </li>
              );
            })}
          </ol>
        </>
      )}
      {error ? (
        <p role="status" aria-live="polite" data-queue-status="error" className="text-xs text-danger">
          {error}
        </p>
      ) : status ? (
        <p role="status" aria-live="polite" data-queue-status={busyWaiting ? 'waiting' : 'ok'} className="text-xs text-fg-muted">
          {status}
        </p>
      ) : null}
    </section>
  );
}
