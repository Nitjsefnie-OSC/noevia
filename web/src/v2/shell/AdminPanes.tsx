import { useCallback, useEffect, useRef, useState } from 'react';
import { Copy, Check } from 'lucide-react';
import { Button, buttonVariants } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import { Badge } from '../components/ui/badge';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { createInvitation, createRecovery, deleteUser, fetchUsers, setUserDisabled, type AuthUser } from '../../shared/api';
import { FEATURES_CHANGED, fetchFeatureSettings, saveFeature, type FeatureInfo } from '../../shared/features/api';
import { t as classicT } from '../../shared/i18n';
import type { MessageKey } from '../../shared/i18n';
import { useSession } from '../data/session';
import { plainError } from '../lib/errors';
import { Choice, Row, Section } from './SettingsPanes';
import '../i18n/common';
import '../i18n/account';
import { t as tNow, useT } from '../i18n';
import { formatDateTime } from '../i18n/format';

// G13 Members and G14 Features: administrator-only Settings panes. Each pane is guarded twice: the Settings dialog
// does not list it for anyone else, and the pane itself renders nothing (and sends no /api/admin/* request) unless
// the signed-in account is an administrator. The server is the real gate; this only decides what is worth asking for.
// Requests are classic's own (src/api.ts and components/features/api.ts); nothing here is a new route.

/** The link a person opens to join or to set a new password: classic's own address shape. */
export function memberLink(kind: 'invite' | 'recovery', token: string, origin: string): string {
  return `${origin}/?${kind}=${encodeURIComponent(token)}`;
}

/** A moment the server sent as seconds or milliseconds, in words; '' when it is not a usable time. */
export function whenExpires(value: unknown): string {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) return '';
  const d = new Date(value < 1e12 ? value * 1000 : value);
  return Number.isNaN(d.getTime()) ? '' : formatDateTime(d.getTime());
}

interface MadeLink { title: string; hint: string; url: string; expires: string }
type Confirm = { kind: 'disable' | 'remove'; person: AuthUser };

export function MembersPane() {
  const { user } = useSession();
  if (user.role !== 'admin') return null;
  return <Members selfId={user.id} />;
}

function Members({ selfId }: { selfId: string }) {
  const t = useT();
  const [people, setPeople] = useState<AuthUser[] | null>(null);
  const [loadError, setLoadError] = useState('');
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const busyNow = useRef(false);
  const [message, setMessage] = useState<{ ok: boolean; warning?: boolean; text: string } | null>(null);
  const [role, setRole] = useState<'member' | 'admin'>('member');
  const [link, setLink] = useState<MadeLink | null>(null);
  const [copy, setCopy] = useState<'idle' | 'done' | 'failed'>('idle');
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [typed, setTyped] = useState('');
  const asked = useRef(0);

  const load = useCallback(async () => {
    const mine = ++asked.current;
    setLoading(true);
    try {
      const { users } = await fetchUsers();
      if (mine === asked.current) { setPeople(users); setLoadError(''); }
    } catch {
      if (mine === asked.current) setLoadError(tNow('account.admin.loadFailed'));
    } finally {
      if (mine === asked.current) setLoading(false);
    }
  }, []);
  useEffect(() => { void load(); return () => { asked.current += 1; }; }, [load]);

  /** One change at a time; the list is read again afterwards so the screen shows what the server holds. */
  const run = async <T,>(
    action: () => Promise<T>,
    done: string | ((result: T) => { text: string; warning?: boolean }),
    failed: string,
  ) => {
    if (busyNow.current) return;
    busyNow.current = true;
    setBusy(true);
    setMessage(null);
    try {
      const result = await action();
      const settled = typeof done === 'function' ? done(result) : { text: done, warning: false };
      setMessage({ ok: true, warning: settled.warning, text: settled.text });
      try { const { users } = await fetchUsers(); setPeople(users); setLoadError(''); }
      catch { setMessage({ ok: true, warning: settled.warning, text: `${settled.text} ${t('account.admin.refreshFailed')}` }); }
    } catch (e) {
      setMessage({ ok: false, text: plainError(e, failed) });
    } finally {
      busyNow.current = false;
      setBusy(false);
    }
  };

  const makeLink = async (kind: 'invite' | 'recovery', person?: AuthUser) => {
    if (busyNow.current || link) return;
    busyNow.current = true;
    setBusy(true);
    setMessage(null);
    setCopy('idle');
    try {
      const made = kind === 'invite' ? await createInvitation(role) : await createRecovery(person!.id);
      setLink({
        url: memberLink(kind, made.token, window.location.origin),
        title: kind === 'invite' ? t(role === 'admin' ? 'account.admin.inviteTitleAdmin' : 'account.admin.inviteTitleMember') : t('account.admin.recoveryTitle', { name: person!.displayName }),
        hint: kind === 'invite'
          ? t('account.admin.inviteHint')
          : t('account.admin.recoveryHint', { name: person!.displayName }),
        expires: whenExpires(made.expiresAt),
      });
      if (kind === 'invite' && role === 'admin') setRole('member'); // an administrator link is a one-off
    } catch (e) {
      setLink(null);
      setMessage({ ok: false, text: plainError(e, kind === 'invite' ? t('account.admin.inviteFailed') : t('account.admin.recoveryFailed')) });
    } finally {
      busyNow.current = false;
      setBusy(false);
    }
  };

  const copyLink = async () => {
    if (!link) return;
    try { await navigator.clipboard.writeText(link.url); setCopy('done'); }
    catch { setCopy('failed'); }
  };

  const closeLink = () => { setLink(null); setCopy('idle'); };
  const closeConfirm = () => { setConfirm(null); setTyped(''); };
  // While a made link is on screen the row buttons stay off, so extra taps cannot mint more single-use links.
  const locked = busy || !!link;
  const person = confirm?.person;
  const typedOk = confirm?.kind !== 'remove' || typed === person?.username;

  return (
    <>
      <Section title={t('account.admin.peopleTitle')} hint={t('account.admin.peopleHint')}>
        {loading && !people && <p role="status" className="text-xs text-fg-subtle">{t('account.admin.loadingPeople')}</p>}
        {loadError && (
          <div className="flex flex-wrap items-center gap-2">
            <p role="alert" className="text-xs text-danger">{loadError}</p>
            <Button size="sm" variant="secondary" onClick={() => void load()}>{t('common.tryAgain')}</Button>
          </div>
        )}
        {people && people.length === 0 && <p className="text-xs text-fg-subtle">{t('account.admin.nobody')}</p>}
        <ul aria-label={t('account.admin.peopleLabel')} className="flex flex-col gap-2">
          {(people ?? []).map((p) => (
            <li key={p.id} className="flex min-h-touch flex-wrap items-center gap-x-3 gap-y-2 rounded-lg bg-surface p-3">
              {/* The name keeps one line (the full name is in the tooltip); the badges and buttons sit beside it when
                  there is room and drop to their own line when there is not, so nothing overlaps at any width. */}
              <span className="flex min-w-0 flex-1 basis-32 flex-col">
                <span className="truncate text-sm text-fg" title={p.displayName || p.username}>{p.displayName || p.username}</span>
                <span className="truncate text-xs text-fg-subtle" title={`@${p.username}`}>@{p.username}</span>
              </span>
              <span className="flex w-full flex-wrap items-center justify-start gap-1.5 sm:w-auto sm:justify-end">
                  <Badge variant="outline">{p.role === 'admin' ? t('account.admin.roleAdmin') : t('account.admin.roleMember')}</Badge>
                  {p.disabled && <Badge variant="warning">{t('account.admin.switchedOff')}</Badge>}
                  {p.id === selfId && <Badge variant="default">{t('account.admin.you')}</Badge>}
                  {p.id !== selfId && (
                    <>
                      <Button size="sm" variant="secondary" disabled={locked} aria-label={t('account.admin.recoveryFor', { name: p.displayName || p.username })} onClick={() => void makeLink('recovery', p)}>{t('account.admin.recoveryLink')}</Button>
                      {p.disabled
                        ? <Button size="sm" variant="secondary" disabled={locked} aria-label={t('account.admin.switchBackOn', { name: p.displayName || p.username })} onClick={() => void run(() => setUserDisabled(p.id, false), t('account.admin.canSignIn', { name: p.displayName || p.username }), t('common.didNotSave'))}>{t('account.admin.switchOn')}</Button>
                        : <Button size="sm" variant="secondary" disabled={locked} aria-label={t('account.admin.switchOffFor', { name: p.displayName || p.username })} onClick={() => setConfirm({ kind: 'disable', person: p })}>{t('account.admin.switchOff')}</Button>}
                      <Button size="sm" variant="outline" className="text-danger hover:bg-hover bg-danger/10" disabled={locked} aria-label={t('account.admin.removeFor', { name: p.displayName || p.username })} onClick={() => { setTyped(''); setConfirm({ kind: 'remove', person: p }); }}>{t('common.remove')}</Button>
                    </>
                  )}
              </span>
            </li>
          ))}
        </ul>
        <Button size="sm" variant="ghost" className="self-start" disabled={loading || locked} onClick={() => void load()}>{loading ? t('common.loading') : t('account.admin.reload')}</Button>
      </Section>

      <Section title={t('account.admin.inviteSection')} hint={t('account.admin.inviteSectionHint')}>
        <Choice label={t('account.admin.joinAs')} value={role} disabled={locked} onChange={setRole} options={[['member', t('account.admin.roleMember')], ['admin', t('account.admin.roleAdmin')]] as const} />
        <Button variant="secondary" className="self-start" disabled={locked || loading} onClick={() => void makeLink('invite')}>{t('account.admin.createInvite')}</Button>
      </Section>

      {/* The made link opens in a dialog over the page (#349): at the foot of a long Members list it sat below the fold on a
          phone, so the tap looked like it did nothing. Focus lands on the link; an outside tap does not close it, because the
          link is shown only once. */}
      <Dialog open={!!link} onOpenChange={(o) => { if (!o) closeLink(); }}>
        <DialogContent onInteractOutside={(e) => e.preventDefault()}>
          <DialogHeader>
            <DialogTitle className="text-lg">{link?.title}</DialogTitle>
            <DialogDescription>{link?.hint}</DialogDescription>
          </DialogHeader>
          <p className="text-xs text-warning">{t('account.admin.linkOnce')}</p>
          <div className="flex flex-wrap items-center gap-2">
            <Input readOnly value={link?.url ?? ''} aria-label={t('account.admin.theLink')} className="min-w-0 flex-1 basis-48" onFocus={(e) => e.currentTarget.select()} />
            <Button variant="secondary" onClick={() => void copyLink()}>{copy === 'done' ? <Check className="text-success" /> : <Copy />} {copy === 'done' ? t('common.copied') : t('account.admin.copyLink')}</Button>
          </div>
          {copy === 'failed' && <p role="alert" className="text-xs text-danger">{t('account.admin.copyFailed')}</p>}
          {link?.expires && <p className="text-xs text-fg-subtle">{t('account.admin.expires', { when: link.expires })}</p>}
          <DialogFooter>
            <Button onClick={closeLink}>{t('common.done')}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {message && (
        <p
          role={message.ok && !message.warning ? 'status' : 'alert'}
          data-admin-revoke-warning={message.warning ? '' : undefined}
          className={!message.ok ? 'text-xs text-danger' : message.warning ? 'text-xs text-warning' : 'text-xs text-fg-muted'}
        >
          {message.text}
        </p>
      )}

      <AlertDialog open={!!confirm} onOpenChange={(o) => { if (!o) closeConfirm(); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{confirm?.kind === 'remove' ? t('account.admin.removeTitle', { name: person?.displayName || person?.username || '' }) : t('account.admin.switchOffTitle', { name: person?.displayName || person?.username || '' })}</AlertDialogTitle>
            <AlertDialogDescription>
              {confirm?.kind === 'remove'
                ? t('account.admin.removeBody', { username: person?.username ?? '' })
                : t('account.admin.switchOffBody', { name: person?.displayName || person?.username || '', username: person?.username ?? '' })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          {confirm?.kind === 'remove' && (
            <label className="flex flex-col gap-1.5 text-xs text-fg-muted">
              {t('account.admin.typeToConfirm', { username: person?.username ?? '' })}
              <Input value={typed} onChange={(e) => setTyped(e.target.value)} autoComplete="off" spellCheck={false} />
            </label>
          )}
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={buttonVariants({ variant: 'destructive' })}
              disabled={!typedOk}
              onClick={() => {
                const c = confirm;
                if (!c) return;
                const name = c.person.displayName || c.person.username;
                if (c.kind === 'remove') {
                  void run(
                    () => deleteUser(c.person.id, c.person.username),
                    (res) => res.revokeConfirmed === false
                      ? {
                          warning: true,
                          text: t('account.admin.removedRevokeUnconfirmed', {
                            name,
                            providers: (res.unconfirmedRevokes?.length ? res.unconfirmedRevokes.join(', ') : 'CLI'),
                          }),
                        }
                      : { text: t('account.admin.removed', { name }) },
                    t('account.admin.removeFailed'),
                  );
                }
                else void run(() => setUserDisabled(c.person.id, true), t('account.admin.isOff', { name }), t('common.didNotSave'));
              }}
            >
              {confirm?.kind === 'remove' ? t('account.admin.removeForGood') : t('account.admin.switchOff')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}

/** The catalogue's wording for a server id, or the server's English when this build has none. */
const worded = (key: string, fallback: string): string => { const text = classicT(key as MessageKey); return text === key ? fallback : text; };

export function FeaturesPane() {
  const { user } = useSession();
  if (user.role !== 'admin') return null;
  return <Features />;
}

function Features() {
  const t = useT();
  const [features, setFeatures] = useState<FeatureInfo[] | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState('');
  const asked = useRef(0);

  const load = useCallback(() => {
    const mine = ++asked.current;
    fetchFeatureSettings()
      .then((f) => { if (mine === asked.current) { setFeatures(f); setError(''); } })
      .catch(() => { if (mine === asked.current) setError(tNow('account.admin.featuresFailed')); });
  }, []);
  useEffect(() => { load(); return () => { asked.current += 1; }; }, [load]);

  const toggle = async (f: FeatureInfo) => {
    if (busy) return;
    setBusy(f.name);
    setError('');
    try {
      const saved = await saveFeature(f.name, !f.enabled);
      setFeatures((list) => list?.map((x) => (x.name === saved.name ? saved : x)) ?? null);
      window.dispatchEvent(new Event(FEATURES_CHANGED));
    } catch (e) {
      setError(plainError(e, t('account.admin.featureChangeFailed', { name: worded(`features.item.${f.id ?? f.name}.label`, f.label) })));
    } finally { setBusy(''); }
  };

  const list = (experimental: boolean) => (features ?? []).filter((f) => !!f.experimental === experimental).map((f) => {
    const id = f.id ?? f.name;
    const label = worded(`features.item.${id}.label`, f.label);
    const unavailableKey = f.unavailableId === 'decisionSetup' ? 'features.unavailable.decisionSetupModels' : `features.unavailable.${f.unavailableId}`;
    const unavailable = f.unavailable ? (f.unavailableId ? worded(unavailableKey, f.unavailable) : f.unavailable) : '';
    const status = busy === f.name ? t('common.saving') : unavailable || (f.locked ? t('account.admin.locked') : '');
    return (
      <Row key={f.name} label={label} hint={[worded(`features.item.${id}.description`, f.description), status].filter(Boolean).join(' ')}>
        <span className="flex flex-col items-end gap-1">
          <Switch aria-label={label} checked={f.enabled} disabled={f.locked || !!busy || (!!f.unavailable && !f.enabled)} onCheckedChange={() => void toggle(f)} />
          {f.pendingRestart && <span role="status" className="text-xs text-warning">{t('account.admin.restart')}</span>}
        </span>
      </Row>
    );
  });
  const regular = list(false);
  const experiments = list(true);

  return (
    <>
      <Section title={t('account.admin.featuresTitle')} hint={t('account.admin.featuresHint')}>
        {!features && !error && <p role="status" className="text-xs text-fg-subtle">{t('account.admin.loadingFeatures')}</p>}
        {features && regular.length === 0 && <p className="text-xs text-fg-subtle">{t('account.admin.noFeatures')}</p>}
        {regular}
      </Section>
      {experiments.length > 0 && (
        <Section title={t('account.admin.experiments')} hint={t('account.admin.experimentsHint')}>
          {experiments}
        </Section>
      )}
      {error && (
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{error}</p>
          {!features && <Button size="sm" variant="secondary" onClick={load}>{t('common.tryAgain')}</Button>}
        </div>
      )}
      <p className="text-xs text-fg-subtle">{t('account.admin.featuresFooter')}</p>
    </>
  );
}
