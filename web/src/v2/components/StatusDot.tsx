import { cn } from '../lib/utils';

export type DotState = 'idle' | 'running' | 'waiting' | 'done' | 'connected' | 'disconnected' | 'busy' | 'error';

const TONE: Record<DotState, string> = {
  idle: 'bg-fg-subtle',
  done: 'bg-fg-subtle',
  disconnected: 'bg-transparent border border-fg-subtle',
  running: 'bg-success',
  connected: 'bg-success',
  waiting: 'bg-warning',
  busy: 'bg-warning',
  error: 'bg-danger',
};

export function StatusDot({ state, className }: { state: DotState; className?: string }) {
  return <span role="img" aria-label={state} className={cn('inline-block size-2 shrink-0 rounded-full', TONE[state], className)} />;
}
