// Settings > Agent: the always-online agent at a glance. Read-only, administrators only. Whether its loop is running, when it last woke, the model line it
// shares with everyone (the same counts the gate keeps), what it holds (counts only) and what it did lately. Nothing is guessed or invented: a number the server
// did not send is not drawn, and a server without the status route shows nothing here (never a fake "all good").
import { useEffect, useRef, useState } from 'react';
import { fetchAgentStatus, type AgentRead, type AgentStatus } from '../data/agent-status';
import { useSession } from '../data/session';
import { useT, type V2Key } from '../i18n';
import '../i18n/settings';
import { formatCount, formatDateTime } from '../i18n/format';
import { cn } from '../lib/utils';
import { SettingCard, SettingRow } from './settings-ui';

const POLL_MS = 15_000;

/** The loop's own state word as a label key; a word this page does not know reads "Unknown", never the raw word. */
const STATE_KEY: Record<string, V2Key> = { idle: 'settings.agent.state.idle', working: 'settings.agent.state.working', running: 'settings.agent.state.working', busy: 'settings.agent.state.working', paused: 'settings.agent.state.paused', stopped: 'settings.agent.state.paused', off: 'settings.agent.state.paused' };
const STATE_DOT: Record<string, string> = { idle: 'bg-success', working: 'bg-success', paused: 'bg-warning' };
const stateGroup = (s: string): 'idle' | 'working' | 'paused' | 'unknown' => (s === 'idle' ? 'idle' : ['working', 'running', 'busy'].includes(s) ? 'working' : ['paused', 'stopped', 'off'].includes(s) ? 'paused' : 'unknown');

const KIND_KEY: Record<string, V2Key> = { wake_skipped: 'settings.agent.kind.wakeSkipped', rest_consolidated: 'settings.agent.kind.consolidated', error: 'settings.agent.kind.error' };
const REASON_KEY: Record<string, V2Key> = {
  user_recent_activity: 'settings.agent.reason.userActive', slot_busy: 'settings.agent.reason.slotBusy', no_model_loaded: 'settings.agent.reason.noModel',
  queue_poll_failed: 'settings.agent.reason.queueFailed', short_to_long_promoted: 'settings.agent.reason.promoted', invalid_action_json: 'settings.agent.reason.badAction', llm_call_failed: 'settings.agent.reason.modelFailed',
};

function Dot({ group }: { group: 'idle' | 'working' | 'paused' | 'unknown' }) {
  return <span aria-hidden className={cn('size-2 rounded-full', STATE_DOT[group] ?? 'bg-fg-subtle')} />;
}

function Body({ s }: { s: AgentStatus }) {
  const t = useT();
  const group = stateGroup(s.state);
  const n = (v: number) => formatCount(v);
  return (
    <>
      <SettingCard title={t('settings.agent.loop')}>
        <SettingRow label={t('settings.agent.state')}>
          <span data-agent-state={group} className="flex items-center gap-1.5 text-sm text-fg"><Dot group={group} />{t(group === 'unknown' ? 'settings.agent.state.unknown' : STATE_KEY[s.state === 'idle' ? 'idle' : group === 'working' ? 'working' : 'paused'])}</span>
        </SettingRow>
        <SettingRow label={t('settings.agent.lastWake')}>
          <span data-agent-lastwake="" className="text-sm text-fg-muted">{s.lastTickMs ? formatDateTime(new Date(s.lastTickMs)) : t('settings.agent.never')}</span>
        </SettingRow>
        {s.lastTickOutcome && <SettingRow label={t('settings.agent.lastResult')}><span className="text-sm text-fg-muted">{REASON_KEY[s.lastTickOutcome] ? t(REASON_KEY[s.lastTickOutcome]) : t('settings.agent.reason.else')}</span></SettingRow>}
        {s.tickCount !== null && <SettingRow label={t('settings.agent.wakes')}><span className="text-sm text-fg-muted">{n(s.tickCount)}</span></SettingRow>}
      </SettingCard>
      {s.queue && (
        <SettingCard title={t('settings.agent.queue')} hint={t('settings.agent.queueHint')}>
          <div data-agent-queue="" className="flex flex-col divide-y divide-border">
            <SettingRow label={t('settings.agent.waiting')}><span className="text-sm text-fg-muted">{n(s.queue.waiting)}</span></SettingRow>
            <SettingRow label={t('settings.agent.peopleWaiting')}><span className="text-sm text-fg-muted">{n(s.queue.userWaiting)}</span></SettingRow>
            <SettingRow label={t('settings.agent.running')}><span className="text-sm text-fg-muted">{n(s.queue.running)}</span></SettingRow>
            {s.queue.swapping && <SettingRow label={t('settings.agent.swapping')}><span className="text-sm text-fg-muted">{t('settings.agent.yes')}</span></SettingRow>}
          </div>
        </SettingCard>
      )}
      {s.counts && (
        <SettingCard title={t('settings.agent.holds')} hint={t('settings.agent.holdsHint')}>
          <div data-agent-counts="" className="flex flex-col divide-y divide-border">
            <SettingRow label={t('settings.agent.activeItems')}><span className="text-sm text-fg-muted">{n(s.counts.activeItems)}</span></SettingRow>
            <SettingRow label={t('settings.agent.shortTerm')}><span className="text-sm text-fg-muted">{n(s.counts.shortTermMemories)}</span></SettingRow>
            <SettingRow label={t('settings.agent.longTerm')}><span className="text-sm text-fg-muted">{n(s.counts.longTermMemories)}</span></SettingRow>
            <SettingRow label={t('settings.agent.methods')}><span className="text-sm text-fg-muted">{n(s.counts.verifiedMethods)}</span></SettingRow>
            <SettingRow label={t('settings.agent.tools')}><span className="text-sm text-fg-muted">{n(s.counts.toolsBuilt)}</span></SettingRow>
            <SettingRow label={t('settings.agent.diary')}><span className="text-sm text-fg-muted">{t(s.counts.diaryLaneEnabled ? 'settings.agent.on' : 'settings.agent.off')}</span></SettingRow>
          </div>
        </SettingCard>
      )}
      <SettingCard title={t('settings.agent.recent')}>
        {s.recent.length === 0 ? <p data-agent-recent-empty="" className="px-1 text-sm text-fg-muted">{t('settings.agent.recentNone')}</p> : (
          <ul data-agent-recent="" className="flex flex-col divide-y divide-border">
            {s.recent.map((a, i) => (
              <li key={`${a.tsMs}-${i}`} className="flex flex-col gap-0.5 py-2">
                <span className={cn('text-sm', a.ok ? 'text-fg' : 'text-warning')}>{KIND_KEY[a.kind] ? t(KIND_KEY[a.kind]) : t('settings.agent.kind.else')}{a.reasonCode ? ` · ${REASON_KEY[a.reasonCode] ? t(REASON_KEY[a.reasonCode]) : t('settings.agent.reason.else')}` : ''}</span>
                <span className="text-xs text-fg-subtle">{formatDateTime(new Date(a.tsMs))}</span>
              </li>
            ))}
          </ul>
        )}
      </SettingCard>
    </>
  );
}

export function AgentPane() {
  const t = useT();
  const isAdmin = useSession().user.role === 'admin';
  const [read, setRead] = useState<AgentRead | null>(null);
  const stopped = useRef(false);

  useEffect(() => {
    if (!isAdmin) return;
    let live = true;
    let timer: number | undefined;
    const ctl = new AbortController();
    const look = async () => {
      window.clearTimeout(timer);
      if (document.visibilityState !== 'hidden') {
        const r = await fetchAgentStatus(ctl.signal);
        if (!live) return;
        setRead(r);
        // A server without the route, or one on another version, will not change its answer while this page is open.
        if (r.kind === 'missing' || r.kind === 'unsupported') { stopped.current = true; return; }
      }
      timer = window.setTimeout(() => void look(), POLL_MS);
    };
    const onVisible = () => { if (document.visibilityState === 'visible' && !stopped.current) void look(); };
    void look();
    document.addEventListener('visibilitychange', onVisible);
    return () => { live = false; ctl.abort(); window.clearTimeout(timer); document.removeEventListener('visibilitychange', onVisible); };
  }, [isAdmin]);

  if (!isAdmin) return <p data-agent-adminonly="" role="status" className="text-sm text-fg-muted">{t('settings.agent.adminOnly')}</p>;
  // A server that reports nothing has no agent to show: the page is then only its switches, without a sentence about what is not there.
  if (read?.kind === 'missing') return null;
  return (
    <div data-agent-pane="" className="flex flex-col gap-4">
      {read?.kind === 'status' && <p data-agent-hint="" className="text-sm text-fg-muted">{t('settings.agent.hint')}</p>}
      {read?.kind === 'unsupported' && <p data-agent-unsupported="" role="status" className="text-sm text-fg-muted">{t('settings.agent.unsupported')}</p>}
      {read?.kind === 'failed' && <p data-agent-failed="" role="status" className="text-sm text-warning">{t('settings.agent.loadFailed')}</p>}
      {read?.kind === 'status' && <Body s={read.status} />}
    </div>
  );
}
