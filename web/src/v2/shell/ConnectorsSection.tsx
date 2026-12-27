import { useCallback, useContext, useEffect, useRef, useState } from 'react';
import { Check, ExternalLink } from 'lucide-react';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import { Button, buttonVariants } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import '../i18n/common';
import '../i18n/account';
import { t as tNow, useT } from '../i18n';
import { formatDateTime } from '../i18n/format';
import { SessionContext } from '../data/session';
import {
  connectDriveAccount, disconnectDriveAccount, fetchConnections, setDriveBackupCopy, setDrivePolicy, setNextcloudPolicy,
  type ConnTool, type DriveInfo, type NextcloudInfo, type ToolMode,
} from '../data/connections-api';
import { connectDrive, type GoogleState } from '../data/backup-api';
import {
  connectorFailure, driveBadge, driveDisconnectBody, groupTools, modesFor, modeWords,
  nextcloudBadge, nextcloudPolicyFailure, sharedMode, toolCounts,
} from '../lib/connections-model';
import { Row, Section } from './settings-ui';
import { useVisibleInterval } from '../lib/poll';

// G10 Google Drive, for every account: connect or disconnect Drive through Google's own sign-in (the code is shown on this
// page and held in this page's memory only), and choose what the assistant may do with each tool (Allow, Ask me first, Block).
// A tool that changes things can never be allowed outright; it always asks first.
// The server-wide backup copy to Drive is the administrator's own switch and appears only for them. Another administrator sees
// only whether the backup Drive has no owner or cannot be read, and can claim it in one step (#189).

const note = 'text-xs text-fg-subtle';
const when = (ms: number | null) => (ms ? formatDateTime(ms) : tNow('common.never').toLowerCase());
const Badge = ({ state, text }: { state: string; text: string }) => (
  <span className={cn('inline-flex max-w-full shrink-0 items-center gap-1 text-xs', state === 'connected' ? 'text-success' : state === 'error' ? 'text-warning' : 'text-fg-subtle')}>
    {state === 'connected' && <Check className="size-3 shrink-0" aria-hidden />}<bdi className="truncate">{text}</bdi>
  </span>
);

/** Allow, Ask me first, Block for one tool. A write has no Allow, and the page says why. */
function ModeControl({ tool, busy, onChange }: { tool: ConnTool; busy: boolean; onChange: (m: ToolMode) => void }) {
  const t = useT();
  const modes = modesFor(tool.write);
  return (
    <span role="radiogroup" aria-label={t('account.conn.mayDo', { tool: tool.label })}
      className={cn('inline-flex max-w-full rounded-md p-0.5 text-xs bg-field max-sm:grid max-sm:w-full', modes.length === 3 ? 'max-sm:grid-cols-3' : 'max-sm:grid-cols-2')}>
      {modes.map((m) => (
        <button key={m} type="button" role="radio" aria-checked={tool.mode === m} disabled={busy} onClick={() => tool.mode !== m && onChange(m)}
          className={cn('min-h-7 rounded-sm px-2 text-center leading-tight sm:whitespace-nowrap phone:min-h-touch phone:px-1.5 disabled:opacity-50', tool.mode === m ? 'bg-selected text-fg' : 'text-fg-muted hover:text-fg')}>{modeWords(m)}</button>
      ))}
    </span>
  );
}

function ToolPermissions({ tools, busy, onSet }: { tools: ConnTool[]; busy: boolean; onSet: (names: string[], mode: ToolMode) => void }) {
  const t = useT();
  const [query, setQuery] = useState('');
  const groups = groupTools(tools, query);
  const c = toolCounts(tools);
  if (tools.length === 0) return <p className={note}>{t('account.conn.noTools')}</p>;
  return (
    <div className="flex min-w-0 flex-col gap-3">
      <p className="text-xs text-fg-muted">{t.plural('account.conn.counts', c.read, { write: c.write, blocked: c.blocked ? t('account.conn.blockedPart', { count: c.blocked }) : '' })} {t('account.conn.alwaysAsks')}</p>
      <Input type="search" className="phone:min-h-touch" aria-label={t('account.conn.find')} placeholder={t('account.conn.find')} value={query} onChange={(e) => setQuery(e.target.value)} />
      {query && groups.length === 0 && <p role="status" className={note}>{t('account.conn.noMatch')}</p>}
      {groups.map((g) => {
        const shared = sharedMode(g.tools);
        const write = g.id === 'write';
        return (
          <div key={g.id} role="group" aria-label={g.title} className="flex min-w-0 flex-col gap-1.5 rounded-lg bg-surface p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-sm font-medium text-fg">{g.title} <span className="text-xs font-normal text-fg-subtle">({g.tools.length})</span></span>
              <label className="flex items-center gap-2 text-xs text-fg-muted">
                {t('account.conn.setAll')}
                <select aria-label={t('account.conn.setEvery', { group: g.title })} disabled={busy} value={shared ?? ''} onChange={(e) => onSet(g.tools.map((t) => t.name), e.target.value as ToolMode)}
                  className="h-8 rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring phone:min-h-touch">
                  {shared === null && <option value="" disabled>{t('account.conn.mixed')}</option>}
                  {modesFor(write).map((m) => <option key={m} value={m}>{modeWords(m)}</option>)}
                </select>
              </label>
            </div>
            {g.tools.map((t) => (
              <div key={t.name} className="flex min-w-0 flex-wrap items-center justify-between gap-2 border-t border-border pt-1.5">
                <bdi className="min-w-0 flex-1 text-sm text-fg wrap-anywhere" title={t.name}>{t.label}</bdi>
                <ModeControl tool={t} busy={busy} onChange={(m) => onSet([t.name], m)} />
              </div>
            ))}
          </div>
        );
      })}
    </div>
  );
}

function DriveCard({ drive, isAdmin, onChange, reload, pollMs }: { drive: DriveInfo; isAdmin: boolean; onChange: (d: DriveInfo) => void; reload: () => Promise<unknown>; pollMs: number }) {
  const t = useT();
  const [busy, setBusy] = useState('');
  const [problem, setProblem] = useState('');
  const [confirmOff, setConfirmOff] = useState(false);
  const [open, setOpen] = useState(false);
  const [claim, setClaim] = useState<GoogleState | null>(null);
  const run = async (label: string, work: () => Promise<void>, failure: string) => {
    setBusy(label); setProblem('');
    try { await work(); return true; } catch (e) { setProblem(plainError(e, failure)); return false; } finally { setBusy(''); }
  };
  const act = (label: string, work: () => Promise<DriveInfo>, failure: string) => run(label, async () => onChange(await work()), failure);
  // The owner's block carries the copy switch; flags are another administrator's view of a slot with no owner or no access.
  const owner = isAdmin && drive.backup?.kind === 'owner' ? drive.backup : null;
  const flags = isAdmin && drive.backup?.kind === 'flags' ? drive.backup : null;
  const claimBackup = () => void run('claim', async () => { setClaim(await connectDrive()); void reload(); }, connectorFailure('claim'));
  // A started claim keeps its Google code on screen (the server may stop flagging the slot at once) until this account owns the slot.
  const claiming = isAdmin && claim?.state === 'pending' && claim.userCode && drive.backup?.kind !== 'owner' ? claim : null;
  // Waiting on Google: ask again every few seconds, so this turns to Connected (or claimed) by itself once it is approved.
  useVisibleInterval((drive.state === 'pending' || !!claiming) && !busy, reload, pollMs);
  const connected = drive.state === 'connected';
  const badge = connected && drive.email ? t('account.conn.connectedAs', { who: drive.email.replace(/@gmail\.com$/, '') }) : driveBadge(drive.state);
  return (
    <div className="flex flex-col gap-3 rounded-lg bg-surface p-3" data-connector="gdrive">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="flex min-w-0 flex-col">
          <span className="text-sm text-fg">Google Drive</span>
          <span className={note}>{t('account.conn.driveBlurb')}</span>
        </span>
        <Badge state={drive.state} text={badge} />
      </div>
      {(flags || claiming) && (
        <div data-backup-slot={claiming ? 'claiming' : flags?.unreadable ? 'unreadable' : 'unclaimed'} className="flex flex-col gap-2 rounded-md bg-field p-3">
          {flags?.unclaimed && !claiming && <p className="text-sm text-fg">{t('account.conn.backupUnclaimed')}</p>}
          {flags?.unreadable && !claiming && <p role="alert" className="text-sm text-danger">{t('account.conn.backupUnreadable')}</p>}
          {claiming ? (
            <div aria-live="polite" className="flex flex-col gap-2">
              <p className="text-sm text-fg">{t('account.conn.openGoogleThen')}</p>
              <output aria-label={t('account.backups.googleCode')} className="font-mono text-lg tracking-widest text-fg">{claiming.userCode}</output>
              <p className={note}>{t('account.conn.waitingAllow')}</p>
              {claiming.verificationUrl && <a href={claiming.verificationUrl} target="_blank" rel="noreferrer" className={cn(buttonVariants({ variant: 'brand' }), 'self-start')}>{t('account.backups.openGoogle')} <ExternalLink aria-hidden /></a>}
            </div>
          ) : (
            <Button variant="brand" className="self-start" disabled={!!busy} onClick={claimBackup}>{busy === 'claim' ? t('account.backups.starting') : t('account.conn.claimBackup')}</Button>
          )}
        </div>
      )}
      {drive.state === 'not-configured' && <p className={note}>{isAdmin ? t('account.conn.driveNotSetUpAdmin') : t('account.conn.driveNotSetUp')}</p>}
      {(drive.state === 'disconnected' || drive.state === 'error') && (
        <div className="flex flex-wrap items-center gap-2">
          {drive.state === 'error' && <span className={cn(note, 'text-warning')}>{t('account.conn.googleReauth')}</span>}
          <Button variant={flags ? 'outline' : 'brand'} disabled={!!busy} onClick={() => void act('connect', connectDriveAccount, connectorFailure('connect'))}>{busy === 'connect' ? t('account.backups.starting') : drive.state === 'error' ? t('account.storage.signInAgain') : t('account.backups.connectDrive')}</Button>
        </div>
      )}
      {drive.state === 'pending' && (
        <div aria-live="polite" className="flex flex-col gap-2 rounded-md p-3 bg-field">
          <p className="text-sm text-fg">{t('account.conn.openGoogleThen')}</p>
          <output aria-label={t('account.backups.googleCode')} className="font-mono text-lg tracking-widest text-fg">{drive.userCode}</output>
          <p className={note}>{t('account.conn.waitingAllow')}</p>
          <div className="flex flex-wrap gap-2">
            {drive.verificationUrl && <a href={drive.verificationUrl} target="_blank" rel="noreferrer" className={buttonVariants({ variant: 'brand' })}>{t('account.backups.openGoogle')} <ExternalLink aria-hidden /></a>}
            <Button variant="outline" disabled={!!busy} onClick={() => void act('cancel', disconnectDriveAccount, connectorFailure('disconnect'))}>{t('common.cancel')}</Button>
          </div>
        </div>
      )}
      {connected && <Button variant="outline" size="sm" className="self-start" disabled={!!busy} onClick={() => setConfirmOff(true)}>{t('account.backups.disconnect')}</Button>}
      {connected && owner && (
        <Row label={t('account.conn.copyBackups')} hint={owner.copyEnabled ? `${t('account.conn.on')} ${owner.copy?.state === 'ok' ? t('account.conn.lastCopy', { when: when(owner.copy.at) }) : t('account.conn.firstCopy')}` : t('account.conn.off')}>
          <Switch aria-label={t('account.conn.copyBackups')} checked={owner.copyEnabled} disabled={!!busy} onCheckedChange={(on) => void act('backup', () => setDriveBackupCopy(on), connectorFailure('backup'))} />
        </Row>
      )}
      {drive.state !== 'not-configured' && (
        <>
          <Button variant="ghost" size="sm" className="-ml-2 self-start px-2 phone:ml-0 phone:px-3" aria-expanded={open} onClick={() => setOpen((v) => !v)}>{open ? t('account.conn.hideChoices') : t('account.conn.showChoices')}</Button>
          {open && <ToolPermissions tools={drive.tools} busy={!!busy} onSet={(names, mode) => void act(`policy:${names.join(',')}`, () => setDrivePolicy(names, mode), connectorFailure('policy'))} />}
          {!connected && <p className={note}>{t('account.conn.choicesKeptDrive')}</p>}
        </>
      )}
      {problem && <p role="alert" className="text-xs text-danger">{problem}</p>}
      <AlertDialog open={confirmOff} onOpenChange={setConfirmOff}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('account.backups.disconnectTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{driveDisconnectBody(!!owner)}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('account.conn.keepConnected')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} onClick={() => void act('disconnect', disconnectDriveAccount, connectorFailure('disconnect'))}>{t('account.backups.disconnect')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

/** Nextcloud per-tool permissions (PUT /api/connectors/nextcloud/policy). Uses the account's connected storage above,
 *  reuses the same ToolPermissions component as Google Drive, and always displays strictly what the server returns after saving. */
function NextcloudCard({ nc, onChange, reload }: { nc: NextcloudInfo; onChange: (n: NextcloudInfo) => void; reload: () => Promise<unknown> }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState('');
  const [open, setOpen] = useState(false);
  const saving = useRef(false);

  const setPolicy = async (names: string[], mode: ToolMode) => {
    if (saving.current) return;
    saving.current = true;
    setBusy(true);
    setProblem('');
    try {
      const updated = await setNextcloudPolicy(names, mode);
      onChange(updated);
    } catch (e) {
      setProblem(nextcloudPolicyFailure(e));
    } finally {
      saving.current = false;
      setBusy(false);
    }
  };

  const connected = nc.state === 'connected';
  const preparing = nc.state === 'error' && !nc.baseUrl;
  const originBlocked = nc.state === 'error' && !!nc.baseUrl;
  const showToolsToggle = !preparing && (nc.tools.length > 0 || connected || nc.state === 'disconnected');

  return (
    <div className="flex min-w-0 flex-col gap-3 rounded-lg bg-surface p-3" data-connector="nextcloud">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="flex min-w-0 flex-col">
          <span className="text-sm text-fg">{t('account.conn.kindNextcloud')}</span>
          <span className={note}>{t('account.conn.ncBlurb')}</span>
        </span>
        <Badge state={nc.state} text={nextcloudBadge(nc)} />
      </div>
      {nc.state === 'disconnected' && <p className={note}>{t('account.conn.ncNeedsStorage')}</p>}
      {originBlocked && <p role="alert" className="text-xs text-warning">{t('account.conn.ncOriginBlocked')}</p>}
      {preparing && (
        <div role="status" className="flex flex-wrap items-center gap-2">
          <span className={note}>{t('account.conn.ncPreparing')}</span>
          <Button type="button" size="sm" variant="outline" className="phone:min-h-touch" onClick={() => void reload()}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {nc.boxes.length > 0 && (
        <p className="text-xs text-fg-subtle wrap-anywhere">
          {t('account.conn.ncToolboxes', { list: nc.boxes.map((b) => `${b.label} (${b.toolCount})`).join(' · ') })}
        </p>
      )}
      {showToolsToggle && (
        <>
          <Button type="button" variant="ghost" size="sm" className="-ml-2 self-start px-2 phone:ml-0 phone:min-h-touch phone:px-3" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
            {open ? t('account.conn.hideChoices') : t('account.conn.showChoices')}
          </Button>
          {open && <ToolPermissions tools={nc.tools} busy={busy} onSet={(names, mode) => void setPolicy(names, mode)} />}
          {!connected && nc.tools.length > 0 && <p className={note}>{t('account.conn.choicesKeptNextcloud')}</p>}
        </>
      )}
      {problem && <p role="alert" className="text-xs text-danger">{problem}</p>}
    </div>
  );
}

/** Connected apps as the server reports them, with connect, disconnect and per-tool choices. */
export const DRIVE_POLL_MS = 3000;
export function ConnectorsSection({ pollMs = DRIVE_POLL_MS }: { pollMs?: number } = {}) {
  const t = useT();
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  const [conns, setConns] = useState<{ drive: DriveInfo | null; nextcloud: NextcloudInfo | null } | null>(null);
  const [error, setError] = useState('');
  const request = useRef(0);
  const load = useCallback(async () => {
    const current = ++request.current;
    try { const v = await fetchConnections(); if (current === request.current) { setConns(v); setError(''); } }
    catch { if (current === request.current) setError(connectorFailure('load')); }
  }, []);
  useEffect(() => { void load(); return () => { request.current += 1; }; }, [load]);
  // A change made on this page wins over a read that was already on its way.
  const update = (patch: Partial<{ drive: DriveInfo | null; nextcloud: NextcloudInfo | null }>) => {
    request.current += 1;
    setConns((c) => ({ drive: null, nextcloud: null, ...c, ...patch }));
    setError('');
  };
  const showNextcloud = !!conns?.nextcloud && conns.nextcloud.state !== 'not-configured';
  return (
    <>
      <Section title={t('account.conn.title')} hint={t('account.conn.hint')}>
        {error && <p role="alert" className="text-xs text-danger">{error} <Button size="sm" variant="ghost" className="phone:min-h-touch" onClick={() => void load()}>{t('common.tryAgain')}</Button></p>}
        {!error && !conns && <p className="text-xs text-fg-subtle">{t('common.loading')}</p>}
        {conns && !conns.drive && !showNextcloud && <p className="text-xs text-fg-subtle">{t('account.conn.none')}</p>}
        {conns?.drive && <DriveCard drive={conns.drive} isAdmin={isAdmin} onChange={(d) => update({ drive: d })} reload={load} pollMs={pollMs} />}
      </Section>
      {showNextcloud && conns?.nextcloud && (
        <Section title={t('account.conn.kindNextcloud')} hint={t('account.conn.ncSectionHint')}>
          <NextcloudCard nc={conns.nextcloud} onChange={(n) => update({ nextcloud: n })} reload={load} />
        </Section>
      )}
    </>
  );
}
