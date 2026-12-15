import { useCallback, useEffect, useState, type ReactNode } from 'react';
import { OctagonX, Play } from 'lucide-react';
import { cn } from '../lib/utils';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { buttonVariants } from '../components/ui/button';
import { useAgentsAvailable } from '../data/agents-availability';
import { AGENTS_CHANGED, announceAgentsChanged, fetchAgentsSettings, putAgentsSettings, stopAllAgents, type AgentsSettings } from '../data/agents-api';
import { useT } from '../i18n';
import '../i18n/common';
import '../i18n/shell';

export interface AgentStop {
  /** False while unread, and when the agents API answers 404 (off, or this account is not allowed): then nothing is shown. */
  shown: boolean;
  paused: boolean;
  busy: boolean;
  /** The last result, for a polite status line. */
  note: { tone: 'ok' | 'error'; text: string } | null;
  askStop: () => void;
  resume: () => void;
  /** The confirmation; render it once next to the control. */
  dialog: ReactNode;
}

/**
 * The global agent Stop, kept outside the customizable Agents layout (redesign 1G slice 07): Stop all cancels every running run of this
 * person and pauses agents (POST /api/agents/stop, confirmed first); Resume lifts the pause (PUT /api/agents/settings). Reads the settings
 * once, on window focus, and when any control announces a change; no polling.
 */
export function useAgentStop(): AgentStop {
  const t = useT();
  // Nothing is requested until the availability probe says the agents API answers for this account (no request that can only be a 404).
  const available = useAgentsAvailable();
  const [settings, setSettings] = useState<AgentsSettings | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [note, setNote] = useState<AgentStop['note']>(null);
  const load = useCallback(async () => {
    try { setSettings(await fetchAgentsSettings()); } catch { /* keep what was read last */ }
  }, []);
  useEffect(() => {
    if (!available) { setSettings(null); return; }
    void load();
    const on = () => void load();
    window.addEventListener(AGENTS_CHANGED, on);
    window.addEventListener('focus', on);
    return () => { window.removeEventListener(AGENTS_CHANGED, on); window.removeEventListener('focus', on); };
  }, [available, load]);

  const stop = async () => {
    setBusy(true); setNote(null);
    try {
      const { cancelled } = await stopAllAgents();
      setNote({ tone: 'ok', text: t.plural('rail.agent.stopped', cancelled) });
      announceAgentsChanged('shell');
    } catch { setNote({ tone: 'error', text: t('rail.agent.failed') }); } finally { setBusy(false); }
  };
  const resume = async () => {
    setBusy(true); setNote(null);
    try {
      setSettings(await putAgentsSettings({ paused: false }));
      setNote({ tone: 'ok', text: t('rail.agent.resumed') });
      announceAgentsChanged('shell');
    } catch { setNote({ tone: 'error', text: t('rail.agent.failed') }); } finally { setBusy(false); }
  };

  const dialog = (
    <AlertDialog open={confirm} onOpenChange={setConfirm}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{t('rail.agent.stopTitle')}</AlertDialogTitle>
          <AlertDialogDescription>{t('rail.agent.stopBody')}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
          <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} onClick={() => { setConfirm(false); void stop(); }}>{t('rail.agent.stopConfirm')}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
  return { shown: settings !== null, paused: settings?.paused === true, busy, note, askStop: () => setConfirm(true), resume: () => void resume(), dialog };
}

/** The phone More sheet in Agent mode: the same Stop (or Resume) as the rail, as a full-width 44 px row. */
export function MoreAgentStop() {
  const t = useT();
  const stop = useAgentStop();
  if (!stop.shown) return null;
  return (
    <div data-more-agent-stop={stop.paused ? 'paused' : 'running'} className="flex flex-col gap-1">
      {stop.paused ? (
        <button type="button" disabled={stop.busy} className="flex h-11 items-center gap-3 rounded-md px-3 text-base hover:bg-hover disabled:opacity-60" onClick={stop.resume}>
          <Play className="size-5 text-fg-muted" strokeWidth={1.75} /> <span className="flex-1 text-left">{t('rail.agent.resume')}</span>
          <span className="text-xs text-warning">{t('rail.agent.pausedBadge')}</span>
        </button>
      ) : (
        <button type="button" disabled={stop.busy} className="flex h-11 items-center gap-3 rounded-md px-3 text-base text-danger hover:bg-hover disabled:opacity-60" onClick={stop.askStop}>
          <OctagonX className="size-5" strokeWidth={1.75} /> {t('rail.agent.stop')}
        </button>
      )}
      <p role="status" className={cn('px-3 text-xs', stop.note?.tone === 'error' ? 'text-danger' : 'text-fg-subtle')}>{stop.note?.text ?? ''}</p>
      {stop.dialog}
    </div>
  );
}
