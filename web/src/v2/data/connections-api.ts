import { apiFetch } from '../../shared/api';
import '../i18n/account';
import { t } from '../i18n';
import { httpsUrl } from '../lib/safe-url';

// Settings > Integrations (G9 storage, G10 Google Drive and Nextcloud, G12 providers): the requests of classic's
// components/connectors/ConnectorsSettings.tsx, on the same routes with the same bodies (GET /api/connectors,
// POST /api/connectors/gdrive/{connect,disconnect}, PUT /api/connectors/gdrive/{policy,backup-copy},
// PUT /api/connectors/nextcloud/policy).
// Storage, provider and ChatGPT calls are src/api.ts as before. Nothing here is a new route, and nothing here
// keeps a code or a token: a Google code lives in the screen that shows it and nowhere else.

export type ToolMode = 'allow' | 'ask' | 'block';
export interface ConnTool { name: string; label: string; write: boolean; mode: ToolMode }
export type ConnState = 'not-configured' | 'disconnected' | 'pending' | 'connected' | 'error';
export type NextcloudState = 'not-configured' | 'disconnected' | 'connected' | 'error';
export interface NextcloudBox { id: string; label: string; toolCount: number }
export interface NextcloudInfo {
  configured: boolean;
  state: NextcloudState;
  account: string | null;
  baseUrl: string | null;
  boxes: NextcloudBox[];
  tools: ConnTool[];
}
/**
 * The server's backup slot, as this account may see it (noevia-rs#879):
 * - `owner`: this administrator's Drive is the backup slot, with the copy switch and the last backup.
 * - `flags`: another administrator's view of a slot that has no owner (`unclaimed`) or cannot be read (`unreadable`).
 * Members, device tokens and administrators with nothing to report get null.
 */
export type DriveBackup =
  | { kind: 'owner'; copyEnabled: boolean; copy: { state: string; at: number | null } | null; lastBackup: { at: number; uploadedBytes: number } | null }
  | { kind: 'flags'; unclaimed: boolean; unreadable: boolean };
export interface DriveInfo {
  state: ConnState; email: string | null; userCode?: string; verificationUrl?: string;
  backup: DriveBackup | null;
  tools: ConnTool[];
}

const MODES: readonly string[] = ['allow', 'ask', 'block'];
const NC_STATES: readonly string[] = ['not-configured', 'disconnected', 'connected', 'error'];
const str = (v: unknown) => (typeof v === 'string' ? v : '');

function tools(v: unknown): ConnTool[] {
  if (!Array.isArray(v)) return [];
  return v.flatMap((t) => {
    const o = (t && typeof t === 'object' ? t : {}) as Record<string, unknown>;
    return str(o.name) ? [{ name: str(o.name), label: str(o.label) || str(o.name), write: o.write === true, mode: (MODES.includes(str(o.mode)) ? o.mode : 'ask') as ToolMode }] : [];
  });
}

function boxes(v: unknown): NextcloudBox[] {
  if (!Array.isArray(v)) return [];
  return v.flatMap((b) => {
    const o = (b && typeof b === 'object' ? b : {}) as Record<string, unknown>;
    const id = str(o.id);
    const label = str(o.label) || id;
    return label ? [{ id: id || label, label, toolCount: typeof o.toolCount === 'number' && Number.isFinite(o.toolCount) ? Math.max(0, Math.floor(o.toolCount)) : 0 }] : [];
  });
}

/** Owner block or flags, told apart by `copyEnabled` (only the owner's block has it). A flags object is never read as a switch that is off. */
export function driveBackup(v: unknown): DriveBackup | null {
  if (!v || typeof v !== 'object') return null;
  const b = v as Record<string, unknown>;
  if (typeof b.copyEnabled === 'boolean') {
    const copy = b.copy && typeof b.copy === 'object' ? (b.copy as Record<string, unknown>) : null;
    const last = b.lastBackup && typeof b.lastBackup === 'object' ? (b.lastBackup as Record<string, unknown>) : null;
    return { kind: 'owner', copyEnabled: b.copyEnabled, copy: copy ? { state: str(copy.state), at: typeof copy.at === 'number' ? copy.at : null } : null, lastBackup: last && typeof last.at === 'number' ? { at: last.at, uploadedBytes: Number(last.uploadedBytes) || 0 } : null };
  }
  const unclaimed = b.unclaimed === true, unreadable = b.unreadable === true;
  return unclaimed || unreadable ? { kind: 'flags', unclaimed, unreadable } : null;
}

function drive(o: Record<string, unknown>): DriveInfo {
  return {
    state: (str(o.state) || 'disconnected') as ConnState, email: str(o.email) || null,
    userCode: str(o.userCode) || undefined, verificationUrl: httpsUrl(o.verificationUrl),
    backup: driveBackup(o.backup),
    tools: tools(o.tools),
  };
}

function nextcloud(o: Record<string, unknown>): NextcloudInfo {
  const rawState = str(o.state);
  const state = (NC_STATES.includes(rawState) ? rawState : 'not-configured') as NextcloudState;
  const configured = o.configured === false ? false : state !== 'not-configured';
  return {
    configured,
    state,
    account: str(o.account) || null,
    baseUrl: str(o.baseUrl) || null,
    boxes: boxes(o.boxes),
    tools: tools(o.tools),
  };
}

async function call<T>(url: string, method = 'GET', body?: unknown): Promise<T> {
  const r = await apiFetch(url, { method, headers: body === undefined ? undefined : { 'Content-Type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
  const data = (await r.json().catch(() => ({}))) as Record<string, unknown>;
  if (!r.ok) throw Object.assign(new Error(typeof data.error === 'string' && data.error ? data.error : `HTTP ${r.status}`), { status: r.status });
  return data as T;
}

/** Connected apps as the server reports them. */
export async function fetchConnections(): Promise<{ drive: DriveInfo | null; nextcloud: NextcloudInfo | null }> {
  const v = await call<{ connectors?: unknown }>('/api/connectors');
  const list = (Array.isArray(v.connectors) ? v.connectors : []) as Record<string, unknown>[];
  const d = list.find((c) => c?.id === 'gdrive');
  const n = list.find((c) => c?.id === 'nextcloud');
  return { drive: d ? drive(d) : null, nextcloud: n ? nextcloud(n) : null };
}

/**
 * Starts Google's sign-in. The tab is opened inside the click (a tab opened after the server answers is blocked as a pop-up),
 * then pointed at Google once the server returns the address; if it was blocked anyway, the page's own "Open Google" link works.
 */
export async function connectDriveAccount(): Promise<DriveInfo> {
  const tab = window.open('about:blank', '_blank');
  try {
    const raw = await call<Record<string, unknown>>('/api/connectors/gdrive/connect', 'POST', {});
    const next = drive(raw);
    // An address that is not https is never opened: the tab closes and the person sees a plain failure (review A3).
    if (str(raw.verificationUrl) && !next.verificationUrl) throw new Error(t('account.link.refused'));
    if (tab && next.verificationUrl) { tab.opener = null; tab.location.href = next.verificationUrl; } else tab?.close();
    return next;
  } catch (e) { tab?.close(); throw e; }
}
/** Ends the sign-in, or cancels one that is still waiting for Google. */
export const disconnectDriveAccount = async () => drive(await call<Record<string, unknown>>('/api/connectors/gdrive/disconnect', 'POST', {}));
export const setDrivePolicy = async (toolNames: string[], mode: ToolMode) => drive(await call<Record<string, unknown>>('/api/connectors/gdrive/policy', 'PUT', { tools: toolNames, mode }));
export const setDriveBackupCopy = async (enabled: boolean) => drive(await call<Record<string, unknown>>('/api/connectors/gdrive/backup-copy', 'PUT', { enabled }));
export const setNextcloudPolicy = async (toolNames: string[], mode: ToolMode) => nextcloud(await call<Record<string, unknown>>('/api/connectors/nextcloud/policy', 'PUT', { tools: toolNames, mode }));
