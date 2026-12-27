import { useCallback, useEffect, useState } from 'react';
import { apiFetch } from '../../shared/api';
import { useAgentsAvailable } from './agents-availability';
import { plainError } from '../lib/errors';
import '../i18n/agents';
import { t } from '../i18n';

export const CHANNELS_CHANGED = 'noevia:channels-changed';

export interface AgentChannel {
  id: string;
  name: string;
  createdAt: number;
  /** 1:1 private isolated backing-store identifier (never shared with Chat projects). */
  projectId: string;
  /** Isolated memory namespace strictly scoped to this channel. */
  memoryNamespace: string;
  /** Optional channel specialty / persona instructions. */
  personaPrompt: string;
  /** Dedicated worker lane identifier for isolated execution/steering. */
  workerLane: string;
}

export function announceChannelsChanged(): void {
  if (typeof window !== 'undefined') window.dispatchEvent(new Event(CHANNELS_CHANGED));
}

export function parseChannel(raw: unknown): AgentChannel | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const id = typeof o.id === 'string' && o.id.trim() ? o.id.trim() : '';
  const name = typeof o.name === 'string' && o.name.trim() ? o.name.trim().toLowerCase() : '';
  if (!id || !name) return null;
  return {
    id,
    name,
    createdAt: typeof o.createdAt === 'number' && Number.isFinite(o.createdAt) ? o.createdAt : 0,
    projectId: typeof o.projectId === 'string' && o.projectId ? o.projectId : `chanproj_${id}`,
    memoryNamespace: typeof o.memoryNamespace === 'string' && o.memoryNamespace ? o.memoryNamespace : `chan:self:${id}`,
    personaPrompt: typeof o.personaPrompt === 'string' ? o.personaPrompt : '',
    workerLane: typeof o.workerLane === 'string' && o.workerLane ? o.workerLane : `lane_${id}`,
  };
}

export function parseChannelsResponse(raw: unknown): AgentChannel[] {
  if (!raw || typeof raw !== 'object') return [];
  const list = (raw as { channels?: unknown }).channels;
  if (!Array.isArray(list)) return [];
  return list.flatMap((entry) => {
    const ch = parseChannel(entry);
    return ch ? [ch] : [];
  });
}

export const RESERVED_CHANNEL_SLUGS = new Set(['brief', 'tasks', 'all', 'everything']);

export function isValidChannelName(name: string): boolean {
  const s = name.trim();
  return s.length >= 1 && s.length <= 40 && /^[A-Za-z0-9_-]+$/.test(s) && !RESERVED_CHANNEL_SLUGS.has(s.toLowerCase());
}

export async function fetchAgentChannels(): Promise<AgentChannel[] | null> {
  const r = await apiFetch('/api/channels');
  if (r.status === 403 || r.status === 404) return null;
  if (!r.ok) throw new Error(`HTTP ${r.status}`);
  return parseChannelsResponse(await r.json());
}

export async function createAgentChannel(name: string, personaPrompt = ''): Promise<AgentChannel> {
  const payload: Record<string, string> = { name: name.trim().toLowerCase() };
  if (personaPrompt.trim()) payload.personaPrompt = personaPrompt.trim();
  const r = await apiFetch('/api/channels', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  });
  const data = await r.json().catch(() => ({}));
  if (!r.ok) {
    const msg = typeof (data as { error?: unknown }).error === 'string' ? (data as { error: string }).error : `HTTP ${r.status}`;
    throw new Error(msg);
  }
  const ch = parseChannel((data as { channel?: unknown }).channel);
  if (!ch) throw new Error('Invalid channel response');
  announceChannelsChanged();
  return ch;
}

export async function updateAgentChannelPersona(id: string, personaPrompt: string): Promise<AgentChannel> {
  const r = await apiFetch(`/api/channels/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ personaPrompt: personaPrompt.trim() }),
  });
  const data = await r.json().catch(() => ({}));
  if (!r.ok) {
    const msg = typeof (data as { error?: unknown }).error === 'string' ? (data as { error: string }).error : `HTTP ${r.status}`;
    throw new Error(msg);
  }
  const ch = parseChannel((data as { channel?: unknown }).channel);
  if (!ch) throw new Error('Invalid channel response');
  announceChannelsChanged();
  return ch;
}

export async function deleteAgentChannel(id: string): Promise<void> {
  const r = await apiFetch(`/api/channels/${encodeURIComponent(id)}`, { method: 'DELETE' });
  if (!r.ok) throw new Error(`HTTP ${r.status}`);
  announceChannelsChanged();
}

export interface AgentChannelsState {
  channels: AgentChannel[];
  loaded: boolean;
  allowed: boolean;
  error: string | null;
  refresh: () => Promise<void>;
}

/**
 * Live `#Channels` list for Agents mode. Never probes `/api/channels` until `useAgentsAvailable()`
 * confirms the account has Agents access, so non-Agents accounts never trigger 403/404 noise.
 */
export function useAgentChannels(): AgentChannelsState {
  const available = useAgentsAvailable();
  const [channels, setChannels] = useState<AgentChannel[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [allowed, setAllowed] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const list = await fetchAgentChannels();
      if (list === null) {
        setAllowed(false);
        setChannels([]);
      } else {
        setAllowed(true);
        setChannels(list);
      }
      setError(null);
    } catch (e) {
      setError(plainError(e, t('agents.err.loadFailed')));
    } finally {
      setLoaded(true);
    }
  }, []);

  useEffect(() => {
    if (!available) {
      setChannels([]);
      setLoaded(false);
      setAllowed(false);
      return;
    }
    void load();
    const onChange = () => void load();
    window.addEventListener('focus', onChange);
    window.addEventListener(CHANNELS_CHANGED, onChange);
    return () => {
      window.removeEventListener('focus', onChange);
      window.removeEventListener(CHANNELS_CHANGED, onChange);
    };
  }, [available, load]);

  return { channels, loaded, allowed, error, refresh: load };
}
