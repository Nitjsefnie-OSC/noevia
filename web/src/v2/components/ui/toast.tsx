import * as React from 'react';
import { createPortal } from 'react-dom';
import { XIcon } from 'lucide-react';
import { cn } from '../../lib/utils';
import { Button } from './button';
import { prefersReducedMotion } from '../../lib/motion';
import '../../i18n/common';
import { useT } from '../../i18n';

export type ToastTone = 'default' | 'success' | 'warning' | 'danger';

export interface ToastAction {
  label: string;
  onClick: () => void;
}

export interface ToastItem {
  id: string;
  message: string;
  tone?: ToastTone;
  durationMs?: number;
  action?: ToastAction;
  closing?: boolean;
}

type Listener = () => void;

const MAX_TOASTS = 4;
const DEFAULT_DURATION_MS = 4500;
const EXIT_ANIM_MS = 160;

let seq = 0;
let items: ToastItem[] = [];
const listeners = new Set<Listener>();
const timers = new Map<string, ReturnType<typeof setTimeout>>();

function emit() {
  for (const fn of listeners) fn();
}

function clearTimer(id: string) {
  const timer = timers.get(id);
  if (timer) {
    clearTimeout(timer);
    timers.delete(id);
  }
}

export function clearToasts() {
  for (const id of Array.from(timers.keys())) clearTimer(id);
  items = [];
  emit();
}

export function getActiveToastTimerCount(): number {
  return timers.size;
}

export function getToasts(): readonly ToastItem[] {
  return items;
}

export function subscribeToasts(listener: Listener): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function dismissToast(id: string) {
  clearTimer(id);
  const existing = items.find((t) => t.id === id);
  if (!existing) return;
  if (existing.closing) return;
  items = items.map((t) => (t.id === id ? { ...t, closing: true } : t));
  emit();
  if (prefersReducedMotion()) {
    items = items.filter((t) => t.id !== id);
    emit();
    return;
  }
  const removeTimer = setTimeout(() => {
    clearTimer(id);
    items = items.filter((t) => t.id !== id);
    emit();
  }, EXIT_ANIM_MS);
  timers.set(id, removeTimer);
}

export function showToast(input: Omit<ToastItem, 'id' | 'closing'>): string {
  const id = `nv-toast-${++seq}`;
  const durationMs = input.durationMs ?? DEFAULT_DURATION_MS;
  const next: ToastItem = { ...input, id, tone: input.tone ?? 'default', durationMs };
  const combined = [...items, next];
  if (combined.length > MAX_TOASTS) {
    const evicted = combined.slice(0, combined.length - MAX_TOASTS);
    for (const old of evicted) clearTimer(old.id);
    items = combined.slice(combined.length - MAX_TOASTS);
  } else {
    items = combined;
  }
  emit();
  if (durationMs > 0) {
    const timer = setTimeout(() => dismissToast(id), durationMs);
    timers.set(id, timer);
  }
  return id;
}

const TONE_CLASS: Record<ToastTone, string> = {
  default: 'bg-popover text-fg',
  success: 'bg-popover text-fg',
  warning: 'bg-popover text-fg',
  danger: 'bg-popover text-danger',
};

export function ToastViewport({ className }: { className?: string }) {
  const t = useT();
  const list = React.useSyncExternalStore(subscribeToasts, getToasts, getToasts);
  if (list.length === 0) return null;

  const viewport = (
    <div
      data-slot="toast-viewport"
      className={cn(
        'pointer-events-none fixed right-4 bottom-4 z-toast flex w-full max-w-sm flex-col gap-2 max-md:right-4 max-md:bottom-tabbar-safe max-md:left-4 max-md:w-auto max-md:max-w-none print:hidden',
        className,
      )}
    >
      {list.map((item) => (
        <div
          key={item.id}
          role={item.tone === 'danger' ? 'alert' : 'status'}
          data-slot="toast"
          data-state={item.closing ? 'closed' : 'open'}
          data-tone={item.tone ?? 'default'}
          className={cn(
            'nv-toast nv-float pointer-events-auto flex items-center gap-3 rounded-lg px-3.5 py-2.5 text-sm shadow-overlay',
            TONE_CLASS[item.tone ?? 'default'],
          )}
        >
          <span className="min-w-0 flex-1 break-words">{item.message}</span>
          {item.action && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={() => {
                item.action?.onClick();
                dismissToast(item.id);
              }}
            >
              {item.action.label}
            </Button>
          )}
          <Button
            type="button"
            size="icon-sm"
            variant="ghost"
            aria-label={t('common.dismiss')}
            onClick={() => dismissToast(item.id)}
          >
            <XIcon className="size-4" />
          </Button>
        </div>
      ))}
    </div>
  );

  if (typeof document !== 'undefined' && document.body) {
    return createPortal(viewport, document.body);
  }
  return viewport;
}
