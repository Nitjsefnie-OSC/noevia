import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { acceptInvitation, completeRecovery, logout, mfaLogin, passwordLogin, probeSession, type AuthUser } from '../../shared/api';
import { plainError } from '../lib/errors';
import '../i18n/auth';
import '../i18n/mfa';
import { t } from '../i18n';
import { addressWithoutEntryParams, currentPasskeySupport, entryLinkErrorMessage, hasEntryParams, readEntryLink, type EntryLink, type PasskeySupport } from '../lib/get-in-model';
import { passkeyStepDeferred } from '../../shared/passkey-later';
import { ACCOUNT_KEYS, SIGN_IN_AGAIN_EVENT, announceSignIn, claimDeviceState, clearDeviceState, dropDiaryOfOthers } from '../../shared/account-device-state';
import { unsavedDiaryWords } from '../../shared/diary-unsent';
import { ACCOUNT_CHANGED_EVENT, ACCOUNT_RELOAD_BLOCKED_EVENT, watchAccountSession } from '../../shared/account-session';
import { AccountChangedScreen, LinkWhileSignedInScreen } from '../shell/GetIn';
import { SignOutAsk } from '../shell/SignOutAsk';
import { StartupMark } from '../shell/StartupMark';
import { signInWithPasskey } from './passkeys';
import { setCodeActor } from '../../shared/code/api';
import { clearChatStreams, signedInAs } from './streaming-state';
import { forgetUnsaved } from './unsaved-boxes';
import { readSetupState } from './setup-api';
import { modeForUser, type WizardMode } from '../lib/setup-core';

// Phase 2: the real account. The same session cookie and endpoints the legacy client uses
// (GET /api/auth/session, POST /api/auth/login/password, POST /api/auth/logout), so signing in on
// either UI signs in both. Passkey sign-in, invitation links and password recovery links are handled here, and so are
// the guided screens (first-run setup of a brand-new server, and the start an invited member has not finished).

interface SessionState {
  user: AuthUser;
  signOut: () => Promise<void>;
  /** The server saved a new Diary choice: every screen that reads the account (rail, mobile tabs, route fallback) sees it at once, without a reload. */
  setDiaryEnabled: (enabled: boolean) => void;
}

/** Exported for tests, which render a screen with a pinned account. */
export const SessionContext = createContext<SessionState | null>(null);

export function useSession(): SessionState {
  const ctx = useContext(SessionContext);
  if (!ctx) throw new Error('useSession must be used inside <SessionGate>');
  return ctx;
}

type Phase =
  | { kind: 'checking' }
  | { kind: 'signed-out'; error?: string; notice?: string }
  | { kind: 'signed-in'; user: AuthUser }
  // The password was right and this account has two-factor on: the page waits for the code, with no session yet.
  | { kind: 'mfa'; mfaToken: string; error?: string }
  // The server says it has never been set up: the first-run wizard. Only reachable through the server's own answer.
  | { kind: 'setup'; publicOrigin: string }
  // Signed in, but this account has not finished its start (an invited member, or an administrator who left setup half done).
  | { kind: 'onboarding'; user: AuthUser }
  // Right after a password sign-in (B7): offer a passkey once, unless "Set up later" is still remembered in this browser.
  | { kind: 'passkey-offer'; user: AuthUser }
  // #1643: another tab changed the browser's account. `blocked` once the automatic reload did not happen (the Diary asks before leaving unsaved text).
  | { kind: 'account-changed'; blocked: boolean }
  // A recovery or invitation link was opened in a browser that is already signed in: the link is for someone signed out, so the
  // person chooses between signing out to use it and staying signed in without it. The account is not claimed until they choose.
  | { kind: 'link-signed-in'; user: AuthUser; link: 'invite' | 'recovery' };

/** What the guided screen is told to show, and how to leave it. `mode` is classic's for the wizard: fresh, resume (administrator) or invited (member); 'passkey' is the one-off passkey offer after a sign-in. */
export interface GuidedProps {
  mode: WizardMode | 'passkey';
  user?: AuthUser;
  publicOrigin?: string;
  onFinished: () => void;
  onSignOut: () => Promise<void>;
}

export interface InviteForm { username: string; displayName: string; password: string; diaryEnabled: boolean }

/** What the sign-in screen is given. `invite` and `recovery` are set while a link from the address is being used. */
export interface SignInProps {
  onSubmit: (username: string, password: string) => Promise<void>;
  onPasskey: (username: string) => Promise<void>;
  onAcceptInvite: (form: InviteForm) => Promise<void>;
  onResetPassword: (password: string) => Promise<void>;
  /** Leave an invitation or reset link and use the ordinary sign-in form. */
  onLeaveLink: () => void;
  /** Set while a password sign-in waits for its second factor. */
  mfa?: { onSubmit: (code: string) => Promise<void>; onCancel: () => void; error?: string };
  error?: string;
  notice?: string;
  checking: boolean;
  passkeys: PasskeySupport;
  link: EntryLink;
}

/** Where a signed-in account goes: its unfinished start when it has one (and this page can show it), else the passkey offer after a fresh
 *  password sign-in (`offerPasskey`: this browser can make one and the person has not said "later" in the last 30 days), else the app.
 *  Classic's order (AuthGate.tsx): unfinished start first, then the offer. */
function nextPhase(user: AuthUser, guided: boolean, offerPasskey = false): Phase {
  // #791 / #1643: this tab is now this account's. Its drafts and last place are claimed (another account's go) and the shared marker names it,
  // so a tab left on a different account finds out before it writes anything.
  claimDeviceState(user.id);
  if (guided && user.onboarded === false) return { kind: 'onboarding', user };
  if (guided && offerPasskey && !passkeyStepDeferred(user.id)) return { kind: 'passkey-offer', user };
  return { kind: 'signed-in', user };
}

export function SessionGate({ signIn, guided, onSignedIn, children }: { signIn: (props: SignInProps) => ReactNode; guided?: (props: GuidedProps) => ReactNode;
  /** The app is about to open for this account; what it needs can be asked for. */ onSignedIn?: () => void; children: ReactNode }) {
  const [phase, setPhase] = useState<Phase>({ kind: 'checking' });
  // Read by the effect that runs once; whether the page has guided screens does not change while it lives.
  const hasGuided = useRef(!!guided);
  const phaseKind = useRef<Phase['kind']>('checking');
  phaseKind.current = phase.kind;
  const opensFor = phase.kind === 'signed-in' ? phase.user.id : '';
  const tell = useRef(onSignedIn);
  tell.current = onSignedIn;
  useLayoutEffect(() => { if (opensFor) tell.current?.(); }, [opensFor]);
  // The challenge the code step answers, read by the callbacks above without re-creating them on every state change.
  const mfaToken = useRef('');
  if (phase.kind === 'mfa') mfaToken.current = phase.mfaToken;
  // The invitation or recovery token lives only here: it is read from the address once and the address is cleaned.
  const [link, setLink] = useState<EntryLink>(() => (typeof window === 'undefined' ? null : readEntryLink(window.location.search)));
  // Read by the effect that runs once: the link the page was opened with, which the session check must not throw away.
  const openedWithLink = useRef(link);
  const [passkeys] = useState<PasskeySupport>(currentPasskeySupport);
  /** The open question before a sign-out. */
  const asked = useRef<((go: boolean) => void) | null>(null);

  useEffect(() => {
    if (hasEntryParams(window.location.search)) window.history.replaceState(window.history.state, '', addressWithoutEntryParams(window.location));
    let live = true;
    void (async () => {
      // Classic asks the server first whether it was ever set up. Only an explicit "not set up" opens the wizard.
      const session = probeSession();
      session.catch(() => undefined);
      if (hasGuided.current) {
        const state = await readSetupState();
        if (!live) return;
        if (state.need === 'needed') { setPhase({ kind: 'setup', publicOrigin: state.publicOrigin }); return; }
      }
      try {
        const user = await session;
        if (!live) return;
        if (phaseKind.current === 'account-changed') return;
        // Also before the question about the link: the tab is this account's from here on, and whatever waited in it for another one goes.
        if (user && openedWithLink.current) { claimDeviceState(user.id); setPhase({ kind: 'link-signed-in', user, link: openedWithLink.current.kind }); return; }
        if (!user) dropDiaryOfOthers();
        setPhase(user ? nextPhase(user, hasGuided.current) : { kind: 'signed-out' });
      } catch { if (live && phaseKind.current !== 'account-changed') setPhase({ kind: 'signed-out', error: t('auth.session.unreachable') }); }
    })();
    // A question that is still open belongs to the account that is leaving: it closes, answered with "stay".
    const stay = () => { asked.current?.(false); };
    // apiFetch raises this on any 401: the session ended (signed out elsewhere, expired). The first-run wizard has no session
    // to lose before its account exists, and a refused setup code must not throw the person out of it.
    const leave = (why: string) => {
      if (phaseKind.current === 'setup' || phaseKind.current === 'account-changed') return;
      // On the sign-in screen there is no session to lose: a refused credential is a 401 too, and wiping the tab's marker here
      // would undo the restore the sign-in itself does (the tab's previous account must stay named for the other tabs).
      if (phaseKind.current === 'signed-out' || phaseKind.current === 'mfa') return;
      stay();
      dropDiaryOfOthers();
      // The one exception: Diary words that aren't saved wait in this tab for the same account; anybody else's sign-in takes them away.
      clearDeviceState({ keepDiary: true });
      clearChatStreams('ran-out');
      setPhase({ kind: 'signed-out', error: why });
    };
    const dropped = () => leave(t('auth.session.ended'));
    // The server still knows this browser: "ended" would be untrue, and he might walk away thinking that he is signed out.
    const again = () => leave(t('auth.session.signInAgain'));
    // #1643: another tab signed in as someone else. Nothing of this tab's account stays on screen while the page reloads; if the
    // reload is declined, the screen says why this tab is empty.
    const changed = () => { stay(); dropDiaryOfOthers(); clearChatStreams(); setPhase({ kind: 'account-changed', blocked: false }); };
    const reloadBlocked = () => { clearChatStreams(); setPhase({ kind: 'account-changed', blocked: true }); };
    window.addEventListener('noevia:unauthorized', dropped);
    window.addEventListener(SIGN_IN_AGAIN_EVENT, again);
    window.addEventListener(ACCOUNT_CHANGED_EVENT, changed);
    window.addEventListener(ACCOUNT_RELOAD_BLOCKED_EVENT, reloadBlocked);
    const stopWatching = watchAccountSession();
    return () => {
      live = false;
      window.removeEventListener('noevia:unauthorized', dropped);
      window.removeEventListener(SIGN_IN_AGAIN_EVENT, again);
      window.removeEventListener(ACCOUNT_CHANGED_EVENT, changed);
      window.removeEventListener(ACCOUNT_RELOAD_BLOCKED_EVENT, reloadBlocked);
      stopWatching();
    };
  }, []);

  const failed = (error: string) => setPhase({ kind: 'signed-out', error });

  const onSubmit = useCallback(async (username: string, password: string) => {
    // #1643: from the credential request on, other tabs of this browser send nothing; a refused credential puts the old marker back.
    const restore = announceSignIn();
    try {
      const result = await passwordLogin(username, password);
      if ('mfaRequired' in result) {
        // No session yet: the previous tab marker stands until the code is accepted.
        restore();
        setPhase({ kind: 'mfa', mfaToken: result.mfaToken });
        return;
      }
      setPhase(nextPhase(result.user, hasGuided.current, passkeys === 'ok'));
    } catch (e) {
      restore();
      failed(plainError(e, t('auth.session.signInFailed')));
    }
  }, [passkeys]);

  // The second step: the code from the app, or a recovery code. A refused code keeps the page on the code; a challenge that
  // is gone (five minutes passed, or it was used) sends the person back to the password.
  const onMfa = useCallback(async (code: string) => {
    if (phaseKind.current !== 'mfa') return;
    const restore = announceSignIn();
    try {
      const token = mfaToken.current;
      const { user } = await mfaLogin(token, code);
      setPhase(nextPhase(user, hasGuided.current, passkeys === 'ok'));
    } catch (e) {
      restore();
      if ((e as { status?: number }).status === 401) { failed(t('mfa.signin.expired')); return; }
      setPhase({ kind: 'mfa', mfaToken: mfaToken.current, error: plainError(e, t('mfa.badCode')) });
    }
  }, [passkeys]);
  const onMfaCancel = useCallback(() => setPhase({ kind: 'signed-out' }), []);

  const onPasskey = useCallback(async (username: string) => {
    const restore = announceSignIn();
    try { setPhase(nextPhase(await signInWithPasskey(username), hasGuided.current)); }
    catch (e) { restore(); failed(e instanceof Error ? e.message : t('auth.session.passkeyFailed')); }
  }, []);

  // Same call and fields as classic's invitation form; a successful accept leaves the new account signed in.
  const onAcceptInvite = useCallback(async (form: InviteForm) => {
    if (link?.kind !== 'invite') return;
    const restore = announceSignIn();
    try {
      const { user } = await acceptInvitation({ token: link.token, username: form.username, displayName: form.displayName || form.username, password: form.password, diaryEnabled: form.diaryEnabled });
      setLink(null);
      setPhase(nextPhase(user, hasGuided.current, passkeys === 'ok'));
    } catch (e) { restore(); failed(entryLinkErrorMessage(e, 'invite')); }
  }, [link, passkeys]);

  // After a reset every session ends, so the person signs in again with the new password.
  const onResetPassword = useCallback(async (password: string) => {
    if (link?.kind !== 'recovery') return;
    const restore = announceSignIn();
    try {
      await completeRecovery(link.token, password);
      restore(); // every session ended: no account is signed in, so the previous marker stands until the next sign-in
      setLink(null);
      setPhase({ kind: 'signed-out', notice: t('auth.session.passwordChanged') });
    } catch (e) { restore(); failed(entryLinkErrorMessage(e, 'recovery')); }
  }, [link]);

  const onLeaveLink = useCallback(() => { setLink(null); setPhase({ kind: 'signed-out' }); }, []);

  // A link opened while signed in: staying signed in lets the link go; the person chose that on screen.
  const stayWithAccount = (user: AuthUser) => { setLink(null); setPhase(nextPhase(user, hasGuided.current)); };

  // The server session stays live until logout resolves: a failed logout keeps the app on screen so the
  // person can retry. logout (api.ts) releases the tab's account and device state only on success.
  const signOutNow = useCallback(async () => {
    await logout();
    clearChatStreams();
    setPhase({ kind: 'signed-out' });
  }, []);
  // Unsaved Diary words go with a sign-out by hand, so he is asked before it, while he is still the one who is signed in. Staying is no failure.
  const [asking, setAsking] = useState<{ user: string; answer: (go: boolean) => void } | null>(null);
  const who = 'user' in phase ? phase.user.id : '';
  const signOut = useCallback(async () => {
    if (who && unsavedDiaryWords(who).length > 0) {
      const go = await new Promise<boolean>((answer) => { asked.current = answer; setAsking({ user: who, answer }); });
      asked.current = null;
      setAsking(null);
      if (!go) return;
    }
    await signOutNow();
  }, [signOutNow, who]);

  // Words that wait behind the sign-in page: he is told that there are some, never which, and closing the tab asks first.
  const waiting = (phase.kind === 'signed-out' || phase.kind === 'mfa') && unsavedDiaryWords().length > 0;
  useEffect(() => {
    if (!waiting) return;
    const warn = (e: BeforeUnloadEvent) => { e.preventDefault(); };
    window.addEventListener('beforeunload', warn);
    return () => { window.removeEventListener('beforeunload', warn); };
  }, [waiting]);

  // Nobody is signed in in this tab, and it may hold words that wait. Whoever signs in in another tab is heard here too; a tab that slept looks when it wakes up.
  const [, drawAgain] = useState(0);
  useEffect(() => {
    if (phase.kind !== 'signed-out' && phase.kind !== 'mfa') return;
    const look = () => { if (dropDiaryOfOthers()) drawAgain((n) => n + 1); };
    const onStorage = (e: StorageEvent) => { if (e.key === null || ACCOUNT_KEYS.includes(e.key)) look(); };
    look();
    window.addEventListener('storage', onStorage); window.addEventListener('focus', look); document.addEventListener('visibilitychange', look);
    return () => { window.removeEventListener('storage', onStorage); window.removeEventListener('focus', look); document.removeEventListener('visibilitychange', look); };
  }, [phase.kind]);

  const setDiaryEnabled = useCallback((diaryEnabled: boolean) => {
    setPhase((p) => (p.kind === 'signed-in' && p.user.diaryEnabled !== diaryEnabled ? { ...p, user: { ...p.user, diaryEnabled } } : p));
  }, []);

  // The guided screen ends by reading the account again, so the page opens as what the server now says (finished, signed in).
  const finishGuided = async () => {
    const user = await probeSession().catch(() => null);
    if (user) claimDeviceState(user.id);
    setPhase(user ? { kind: 'signed-in', user } : { kind: 'signed-out' });
  };
  const view = () => {
  if (phase.kind === 'account-changed') return phase.blocked ? <AccountChangedScreen /> : <StartupMark />;
  if (phase.kind === 'link-signed-in') {
    // Signing out keeps the link, so the sign-in screen then shows its reset or join form with the same token.
    return <LinkWhileSignedInScreen kind={phase.link} name={phase.user.displayName || phase.user.username} onSignOut={signOut} onStay={() => stayWithAccount(phase.user)} />;
  }
  if ((phase.kind === 'setup' || phase.kind === 'onboarding' || phase.kind === 'passkey-offer') && guided) {
    const mode: GuidedProps['mode'] = phase.kind === 'setup' ? 'fresh' : phase.kind === 'passkey-offer' ? 'passkey' : modeForUser(phase.user.role);
    return <>{guided({ mode, user: phase.kind === 'setup' ? undefined : phase.user, publicOrigin: phase.kind === 'setup' ? phase.publicOrigin : undefined, onFinished: () => void finishGuided(), onSignOut: signOut })}</>;
  }
  if (phase.kind !== 'signed-in') {
    const out = phase.kind === 'signed-out' ? phase : undefined;
    const mfa = phase.kind === 'mfa' ? { onSubmit: onMfa, onCancel: onMfaCancel, error: phase.error } : undefined;
    return <>{signIn({ onSubmit, onPasskey, onAcceptInvite, onResetPassword, onLeaveLink, mfa, error: out?.error, notice: out?.notice ?? (waiting ? t('auth.session.wordsWaiting') : undefined), checking: phase.kind === 'checking', passkeys, link })}</>;
  }
  return <SessionContext.Provider value={{ user: phase.user, signOut, setDiaryEnabled }}><CodeActor admin={phase.user.role === 'admin'} userId={phase.user.id} />{children}</SessionContext.Provider>;
  };
  return <>{view()}{asking && asking.user === who && <SignOutAsk userId={who} onAnswer={asking.answer} />}</>;
}

/** Tells the Code request helpers whether this account may start or answer tasks (they refuse to send those for anyone else),
 *  and clears any background chat streams and unsaved words of the project boxes when the signed-in account tree unmounts or switches users. */
function CodeActor({ admin, userId }: { admin: boolean; userId: string }) {
  useEffect(() => { setCodeActor(admin); return () => setCodeActor(false); }, [admin]);
  useEffect(() => { signedInAs(userId); return () => { clearChatStreams('unmounted'); forgetUnsaved(); }; }, [userId]);
  return null;
}
