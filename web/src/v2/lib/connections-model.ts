// Rules and wording for Settings > Integrations (Google Drive, Nextcloud, storage sign-in, providers, ChatGPT): pure, no React and no
// network, so they are unit-tested. Classic's StoragePicker.tsx, ProviderForm.tsx, ConnectorsSettings.tsx and ChatGptConnect.tsx decide
// the same things; the sentences here are for a person who has never seen a server. The server's own words are never shown, only
// sentences from this file chosen by the server's stable error codes (plainError lets a clean sentence through, nothing else).
import type { StorageConnection, StorageSaveResult } from '../../shared/api';
import type { ConnTool, NextcloudInfo, ToolMode } from '../data/connections-api';
import { plainError } from './errors';
import '../i18n/account';
import { t, tPlural } from '../i18n';
import { formatCount } from '../i18n/format';
import { t as sharedT } from '../../shared/i18n';
import { toolLabel } from '../../shared/tool-copy';

// ---------- Nextcloud and storage ----------

/** The address a person opens Nextcloud with, from a saved WebDAV address or a Files-app address (same rule as classic's #1427): https only, no login and no app path. */
export function nextcloudSignInAddress(raw: string): string {
  let url: URL;
  try { url = new URL(String(raw || '').trim()); } catch { return ''; }
  if (url.protocol !== 'https:' || url.username || url.password) return '';
  const path = url.pathname.replace(/\/(?:remote\.php|index\.php|apps|ocs|login|status\.php)(?:\/.*)?$/i, '').replace(/\/+$/, '');
  return `${url.protocol}//${url.host}${path}`;
}

/** A WebDAV address that is really a Nextcloud server, so the one-click sign-in can be offered instead. */
export const looksLikeNextcloud = (raw: string) => /\/remote\.php\/(?:dav|webdav)(?:\/|$)/i.test(String(raw || ''));

export const minutesFor = (seconds?: number) => Math.max(1, Math.ceil((seconds || 300) / 60));
const waitWords = (seconds?: number) => tPlural('account.conn.waitMinutes', minutesFor(seconds));

/** What went wrong signing in to Nextcloud, from the server's stable code (classic's nextcloudProblem). */
export function nextcloudProblem(e: unknown): string {
  const err = (e ?? {}) as { code?: string; reason?: string; retryAfter?: number };
  switch (err.code) {
    case 'nextcloudHttpsRequired': return t('account.conn.ncHttps');
    case 'nextcloudUnreachable': return err.reason === 'timeout' ? t('account.conn.ncTimeout')
      : err.reason === 'redirect' ? t('account.conn.ncRedirect')
      : t('account.conn.ncUnreachable');
    case 'nextcloudNotFound': return t('account.conn.ncNotFound');
    case 'nextcloudThrottled': return t('account.conn.ncThrottled', { wait: waitWords(err.retryAfter) });
    case 'nextcloudFlowExpired': return t('account.conn.ncExpired');
    case 'storageLoginRejected': return t('account.conn.ncRejected');
    case 'storageFolderRefused': return t('account.conn.stFolderRefused');
    default: return plainError(e, t('account.conn.ncFailed'));
  }
}

/** The line shown after a save: a plain success, or the server's "saved but could not be checked" cases in words. A new folder, and Nextcloud,
 *  have no Test button beside them, so there the line names the folder list, which shows the same (`folder`: only the folder was changed). */
export function savedNote(saved: StorageSaveResult, ok: string, folder = false): string {
  if (saved.warningCode === 'storageThrottled') return t('account.conn.savedThrottled', { wait: waitWords(saved.retryAfter) });
  if (saved.warningCode === 'storageUnverified') {
    if (saved.reason === 'redirect') return t('account.conn.savedRedirect');
    if (saved.reason === 'timeout') return t('account.conn.savedTimeout');
    return t(folder && saved.kind === 's3' ? 'account.conn.savedUntested' : saved.kind === 'nextcloud' || folder ? 'account.conn.savedUnlisted' : 'account.conn.savedUnverified');
  }
  return ok;
}

export const FOLDER_NAME_MAX = 200;
export const FOLDER_PATH_MAX = 500;
/** Bidi format/override/isolate/mark controls plus C0/DEL/C1 control characters. */
export const UNSAFE_FOLDER_CHARS = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/;
/** Offline/network error messages across Node, Chromium, Safari, and Firefox. */
export const OFFLINE_ERROR_RE = /could not be reached|^fetch failed$|failed to fetch|load failed|networkerror|network request failed/i;

/** Plain validation for a single new folder name (and combined path length <= 500 units) before sending anything. */
export function validateFolderName(raw: string, parentPath = ''): string | null {
  const name = raw.trim();
  if (!name) return t('account.storage.newFolderEmpty');
  if (name.length > FOLDER_NAME_MAX) return t('account.storage.newFolderTooLong');
  if (name === '.' || name === '..' || /[/\\]/.test(name) || UNSAFE_FOLDER_CHARS.test(name)) return t('account.storage.newFolderBadName');
  const cleanParent = parentPath.trim().replace(/^\/+|\/+$/g, '');
  const fullPath = cleanParent ? `${cleanParent}/${name}` : name;
  if (fullPath.length > FOLDER_PATH_MAX) return t('account.storage.newFolderPathTooLong');
  return null;
}

/** A failed save or test in the connection form ('save', 'test'), a folder that could not be listed or saved with the saved sign-in
 *  ('browse', 'folder'), finding a space ('find'), or creating a folder ('createFolder'): what went wrong and what to do. The save route
 *  sends codes. The folder list, folder create, and test send fixed texts with the storage server's answer in them, so the number is read
 *  from there; the server's raw text is never shown. */
export function storageProblem(e: unknown, action: 'save' | 'test' | 'browse' | 'folder' | 'find' | 'createFolder'): string {
  const { code, message = '', status: httpStatus } = (e ?? {}) as { code?: string; message?: string; status?: number };
  const picking = action === 'browse' || action === 'folder' || action === 'createFolder';
  const rejected = () => t(picking ? 'account.conn.stSavedRejected' : 'account.conn.storageRejected');
  if (code === 'storageLoginRejected') return rejected();
  if (code === 'diary_tainted_external_refused') return t('account.conn.stDiaryLock');
  if (code === 'storageChanged' || (picking && code === 'storageSecretRequired')) return t('account.conn.stChanged');
  if (code === 'storageFolderRefused') return t('account.conn.stFolderRefused');
  if (code === 'storageSpaceNotOffered') return t('account.storage.findNone');
  if (code === 'storageSecretRequired') return t('account.conn.stNeedSecret');
  if (action === 'createFolder') {
    if (/S3|object store|does not support folders/i.test(message)) return t('account.storage.newFolderS3');
    if (/no browsable storage/i.test(message)) return t('account.storage.newFolderNoStorage');
    if (/not approved for member connections/.test(message)) return t('account.conn.stNotAllowed');
    const mkcol = /could not create ".*" \((\d{3})\)/.exec(message);
    const codeNum = mkcol ? Number(mkcol[1]) : 0;
    if (codeNum === 401 || httpStatus === 401) return rejected();
    if (codeNum === 403 || httpStatus === 403) return t('account.storage.newFolderNoPermission');
    if (codeNum === 409) return t('account.storage.newFolderNoParent');
    if (codeNum === 429 || httpStatus === 429) return t('account.conn.stThrottled');
    if (httpStatus === 503) return t('account.storage.newFolderBusy');
    if (httpStatus === 504 || /did not answer in time|aborted due to timeout/.test(message)) return t('account.conn.stTimeout');
    if (OFFLINE_ERROR_RE.test(message)) return t('account.conn.stUnreachable');
    if (httpStatus === 400 || /invalid folder path|storage path could not be checked/i.test(message)) return t('account.storage.newFolderBadName');
    return t('account.storage.newFolderFailed');
  }
  const answered = /^(storage|the storage server|WebDAV|S3) returned (\d{3})\b/.exec(message);
  if (answered) {
    const [s3, status] = [answered[1] === 'S3', Number(answered[2])];
    if (status === 401 || (s3 && status === 403)) return rejected();
    if (status === 403) return t('account.conn.stNoPermission');
    if (status === 404) return t(s3 ? 'account.conn.stNoBucket' : picking ? 'account.conn.stNoFolder' : 'account.conn.stNotThere');
    if (status === 429) return t('account.conn.stThrottled');
    if (status >= 500) return t('account.conn.stServerTrouble');
  }
  if (/did not answer in time|aborted due to timeout/.test(message)) return t('account.conn.stTimeout');
  if (OFFLINE_ERROR_RE.test(message)) return t('account.conn.stUnreachable');
  if (/not approved for member connections/.test(message)) return t('account.conn.stNotAllowed');
  // Finding an address can be answered with the server's own sentences (a list too long, a connection changed elsewhere): never shown.
  if (action === 'find') return t('account.storage.findFailed');
  return plainError(e, t(action === 'test' ? 'account.conn.storageTestFailed' : action === 'browse' ? 'account.conn.stBrowseFailed' : 'account.conn.storageSaveFailed'));
}

/** Did the storage say that this folder does not exist? Any other failure says nothing about the folder. */
export const folderNotThere = (e: unknown) => /^(storage|the storage server|WebDAV) returned 404\b/.test((e as { message?: string } | null)?.message ?? '');

const bare = (s?: string) => String(s ?? '').replace(/\/+$/, '');
/** Would the server keep the saved password for this connection? The same rule as its save route: only while the kind, the address and the
 *  username (for S3 also the bucket and region) are the saved ones. The server decides; this only words the form before anything is sent. */
export function keepsSavedSecret(next: StorageConnection, saved: StorageConnection | null): boolean {
  return !!saved?.secretConfigured && next.kind === saved.kind && next.kind !== 'local' && bare(next.baseUrl) === bare(saved.baseUrl) && next.username === saved.username
    && (next.kind !== 's3' || (bare(next.bucket) === bare(saved.bucket) && (next.region || 'us-east-1') === (saved.region || 'us-east-1')));
}

/** Does this form lead to another place than the saved one? Then the Diary and the files stay behind, and the form says so before anything is saved.
 *  `signIn` is the address in the Nextcloud box, which is not part of the connection until the sign-in is done. */
export function leadsElsewhere(next: StorageConnection, saved: StorageConnection | null, signIn = ''): boolean {
  if (!saved) return false;
  if (next.kind !== saved.kind) return true;
  if (next.kind === 'local') return false;
  if (next.kind === 'nextcloud') return !!signIn.trim() && bare(signIn.trim()) !== nextcloudSignInAddress(saved.baseUrl);
  return bare(next.baseUrl) !== bare(saved.baseUrl) || next.username !== saved.username || (next.kind === 's3' && bare(next.bucket) !== bare(saved.bucket));
}

/** Would saving this form leave the Diary without a folder of its own, where it has one now (or nothing is connected)? The server then takes every
 *  copy from a linked folder out of the projects (server-projects `Diary::of`). Nextcloud's sign-in fills in a folder itself. */
export function losesDiaryFolder(next: StorageConnection, saved: StorageConnection | null): boolean {
  const none = (c: StorageConnection) => c.kind === 's3' || (c.kind === 'webdav' && !c.corpusRoot.replace(/\//g, '').trim());
  return none(next) && !(saved && none(saved));
}

/** What is still missing before a WebDAV or S3 connection can be tested or saved, or null. */
export function storageMissing(next: StorageConnection, secret: string, saved: StorageConnection | null): string | null {
  if (next.kind === 'local' || secret || keepsSavedSecret(next, saved)) return next.kind === 'local' || (next.baseUrl.trim() && next.username) ? null : t('account.conn.stNeedDetails');
  return t(saved?.secretConfigured && saved.kind === next.kind && next.baseUrl.trim() && next.username ? 'account.conn.stNeedSecret' : 'account.conn.stNeedDetails');
}

/** The folder above, '' for the top. */
export const parentFolder = (path: string): string => { const clean = path.replace(/^\/+|\/+$/g, ''); return clean.includes('/') ? clean.slice(0, clean.lastIndexOf('/')) : ''; };

export const storageKinds = (): readonly (readonly [StorageConnection['kind'], string])[] => [
  ['local', t('account.conn.kindLocal')], ['nextcloud', t('account.conn.kindNextcloud')], ['webdav', t('account.conn.kindWebdav')], ['s3', t('account.conn.kindS3')],
];

/** What a blank-kind answer from the server shows as. */
export const storageKindName = (kind: StorageConnection['kind']) => storageKinds().find(([k]) => k === kind)?.[1] ?? t('account.conn.storage');

/** Can the Nextcloud sign-in button be used? An address is needed; a pending sign-in or a start in flight blocks a second one. */
export const canStartSignIn = (address: string, waiting: boolean, starting: boolean) => !!address.trim() && !waiting && !starting;

// ---------- Google Drive and tool permissions ----------

export const modeWords = (m: ToolMode): string => t(m === 'allow' ? 'account.conn.modeAllow' : m === 'ask' ? 'account.conn.modeAsk' : 'account.conn.modeBlock');

/** Writes always ask: a write cannot be allowed outright (classic disables that choice and says why). */
export const modesFor = (write: boolean): ToolMode[] => (write ? ['ask', 'block'] : ['allow', 'ask', 'block']);

/** Each tool is named from the catalogue by its id (#326), the server's label only for an id this build does not word;
 *  the search matches that name and the raw id. */
export function groupTools(all: ConnTool[], query = ''): { id: 'read' | 'write'; title: string; tools: ConnTool[] }[] {
  const tools = all.map((tool) => ({ ...tool, label: toolLabel(sharedT, tool.name, { label: tool.label }) }));
  const q = query.trim().toLowerCase();
  const hit = (t: ConnTool) => !q || `${t.label} ${t.name}`.toLowerCase().includes(q);
  return [
    { id: 'read' as const, title: t('account.conn.groupRead'), tools: tools.filter((t) => !t.write && hit(t)) },
    { id: 'write' as const, title: t('account.conn.groupWrite'), tools: tools.filter((t) => t.write && hit(t)) },
  ].filter((g) => g.tools.length > 0);
}

/** The shared mode of a group, or null when its tools differ (the select then shows "Mixed"). */
export const sharedMode = (tools: ConnTool[]): ToolMode | null => { const m = [...new Set(tools.map((t) => t.mode))]; return m.length === 1 ? m[0] : null; };

export function toolCounts(tools: ConnTool[]): { read: number; write: number; blocked: number } {
  return { read: tools.filter((t) => !t.write && t.mode !== 'block').length, write: tools.filter((t) => t.write && t.mode !== 'block').length, blocked: tools.filter((t) => t.mode === 'block').length };
}

export const driveBadge = (state: string): string => {
  switch (state) {
    case 'connected': return t('account.conn.badgeConnected');
    case 'pending': return t('account.conn.badgePending');
    case 'error': return t('account.conn.badgeError');
    case 'disconnected': return t('account.conn.badgeDisconnected');
    case 'not-configured': return t('account.conn.badgeNotConfigured');
    default: return state;
  }
};

export const nextcloudBadge = (nc: Pick<NextcloudInfo, 'state' | 'account' | 'baseUrl'>): string => {
  switch (nc.state) {
    case 'connected': return nc.account ? t('account.conn.connectedAs', { who: nc.account }) : t('account.conn.badgeConnected');
    case 'disconnected': return t('account.conn.badgeDisconnected');
    case 'error': return nc.baseUrl ? t('account.conn.ncBadgeNotAllowed') : t('account.conn.ncBadgePreparing');
    case 'not-configured': return t('account.conn.badgeNotConfigured');
  }
};

/** Plain failure wording for saving Nextcloud tool permissions (never raw server words). */
export function nextcloudPolicyFailure(e: unknown): string {
  const status = (e as { status?: number } | null)?.status;
  if (status === 503) return t('account.conn.ncBusy');
  if (status === 401 || status === 403) return t('account.conn.ncPolicyNotAllowed');
  if (status === 400) return t('account.conn.ncPolicyRefused');
  return connectorFailure('policy');
}

/** Short, plain failure sentences for the connectors page; the server's own wording is not shown. */
export const connectorFailure = (kind: 'load' | 'connect' | 'disconnect' | 'policy' | 'backup' | 'claim'): string => t(`account.conn.failure.${kind}` as const);

export const driveDisconnectBody = (hasBackup: boolean) => t(hasBackup ? 'account.conn.driveOffBodyBackup' : 'account.conn.driveOffBody');

// ---------- Providers ----------

export const PROVIDER_CONTEXT_MIN = 2048;
export const PROVIDER_CONTEXT_MAX = 2000000;
/** '' means "use the default"; digits with optional thousands separators are a number; anything else is invalid. */
export function parseContextInput(raw: string): number | null | 'invalid' {
  const text = raw.replace(/[\s,'  ]/g, '');
  if (!text) return null;
  if (!/^\d+$/.test(text)) return 'invalid';
  const n = Number(text);
  return n >= PROVIDER_CONTEXT_MIN && n <= PROVIDER_CONTEXT_MAX ? n : 'invalid';
}

/** The server's trial-terms host rule: nvidia.com or any subdomain. */
export function isNvidiaHost(baseUrl: string): boolean {
  try { const host = new URL(baseUrl.trim()).hostname.toLowerCase().replace(/\.+$/, ''); return host === 'nvidia.com' || host.endsWith('.nvidia.com'); } catch { return false; }
}

/** scheme://host:port, or null for an address that is not one. A saved key never follows a provider to another origin. */
export function originOf(url: string): string | null {
  try {
    const u = new URL(url.trim());
    return u.protocol === 'http:' || u.protocol === 'https:' ? u.origin : null;
  } catch { return null; }
}

export interface ProviderDraft { label: string; baseUrl: string; apiKey: string; defaultModel: string; contextTokens: string }

/** What is wrong with a provider form before anything is sent, or null. `saved` is the row being edited, if any. */
export function providerProblem(d: ProviderDraft, saved?: { baseUrl?: string; apiKeyMasked?: string | null }): string | null {
  if (!d.label.trim()) return t('account.conn.provName');
  if (!d.baseUrl.trim()) return t('account.conn.provAddress');
  if (originOf(d.baseUrl) === null) return t('account.conn.provNotAddress');
  if (parseContextInput(d.contextTokens) === 'invalid') return t('account.conn.provContext', { min: formatCount(PROVIDER_CONTEXT_MIN, undefined, 0), max: formatCount(PROVIDER_CONTEXT_MAX, undefined, 0) });
  if (saved && d.baseUrl.trim().replace(/\/+$/, '') !== saved.baseUrl && !d.apiKey.trim() && saved.apiKeyMasked && originOf(d.baseUrl) !== originOf(saved.baseUrl ?? '')) return t('account.conn.provMoved');
  return null;
}

export const providerFailure = (kind: 'connect' | 'save' | 'remove' | 'load' | 'kept'): string => t(`account.conn.provFail.${kind}` as const);

// ---------- ChatGPT ----------

export const chatgptFailure = (kind: 'start' | 'expired' | 'failed' | 'disconnect'): string => t(`account.conn.gptFail.${kind}` as const);

/** Seconds to wait before the next poll: the server's own pace when it sends one, never faster than a second. */
export const pollDelayMs = (intervalSeconds: number | undefined, fallbackSeconds: number) => Math.max(1, intervalSeconds ?? fallbackSeconds) * 1000;
