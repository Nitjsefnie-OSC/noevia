// Settings > General, Chat, Keybindings, About and Archive. General and Chat hold the account's own preferences (the same record the Account page used to
// carry), each row with its reset icon and a Restore defaults button; Keybindings lists the shortcuts Noevia really has; About shows the build and the
// open-source notices; Archive lists archived chats and puts one back. Nothing here is a new server route.
import { useEffect, useState } from 'react';
import { ArchiveRestore, RotateCcw } from 'lucide-react';
import { savePreferences, useAccountPreferences } from '../../shared/user-preferences';
import { restorePatch } from '../../shared/chat-archive';
import { Button } from '../components/ui/button';
import { Switch } from '../components/ui/switch';
import { shortAge, useOptionalWorkspace } from '../data/workspace';
import { useT } from '../i18n';
import '../i18n/chat';
import '../i18n/common';
import '../i18n/settings';
import '../i18n/shell';
import { NOTICES, T3_MIT_TEXT, T3_NOTICE } from '../lib/licenses';
import { LanguageSection, PreferencesSection } from './SettingsPanes';
import { Row, Section } from './settings-ui';
import type { Appearance } from './theme';

type Act = (fn: () => Promise<unknown>, done: string | (() => string)) => Promise<boolean>;

/** The save helper both preference pages use: runs the save, shows its words (or the failure) under the heading. */
function useAct() {
  const t = useT();
  const [status, setStatus] = useState<string | (() => string)>('');
  const act: Act = async (fn, done) => {
    setStatus('');
    try { await fn(); setStatus(() => done); return true; } catch { setStatus(t('common.didNotSave')); return false; }
  };
  const line = typeof status === 'function' ? status() : status;
  return { act, line };
}

function Restore({ onRestore }: { onRestore: () => void }) {
  const t = useT();
  return (
    <div className="flex justify-end">
      <Button variant="outline" size="sm" data-restore-defaults="" onClick={onRestore}><RotateCcw strokeWidth={1.75} /> {t('settings.restoreDefaults')}</Button>
    </div>
  );
}

export function GeneralPane({ onOpenPage }: { onOpenPage: (page: string) => void }) {
  const t = useT();
  const { act, line } = useAct();
  return (
    <div data-general-pane="" className="flex flex-col gap-6">
      <p className="text-sm text-fg-muted">{t('settings.general.hint')}</p>
      <Restore onRestore={() => void act(() => savePreferences({ locale: 'system', notifications: { replyFinished: true, approvalNeeded: true } }), t('settings.restored'))} />
      {line && <p role="status" className="text-sm text-fg-muted">{line}</p>}
      <LanguageSection act={act} />
      <PreferencesSection act={act} part="notify" />
      <Section title={t('settings.general.sidebarTitle')}>
        <Row label={t('settings.general.sidebarRow')} hint={t('settings.general.sidebarHint')}>
          <Button size="sm" variant="outline" onClick={() => onOpenPage('Layout')}>{t('settings.general.openLayout')}</Button>
        </Row>
      </Section>
    </div>
  );
}

export function ChatPane({ appearance, setAppearance, onOpenPage }: { appearance: Appearance; setAppearance: (a: Appearance) => void; onOpenPage: (page: string) => void }) {
  const t = useT();
  const { act, line } = useAct();
  return (
    <div data-chat-pane="" className="flex flex-col gap-6">
      <Restore onRestore={() => { setAppearance({ ...appearance, reduceMotion: false }); void act(() => savePreferences({ sendKey: 'enter' }), t('settings.restored')); }} />
      {line && <p role="status" className="text-sm text-fg-muted">{line}</p>}
      <PreferencesSection act={act} part="send" />
      <Section title={t('settings.chat.styleTitle')}>
        <Row label={t('settings.chat.styleRow')} hint={t('settings.chat.styleHint')}>
          <Button size="sm" variant="outline" onClick={() => onOpenPage('Assistant')}>{t('settings.chat.openStyle')}</Button>
        </Row>
      </Section>
      <Section title={t('settings.chat.a11yTitle')}>
        <Row label={t('settings.motion.title')} hint={t('settings.motion.hint')} isDefault={!appearance.reduceMotion} onReset={() => setAppearance({ ...appearance, reduceMotion: false })}>
          <Switch aria-label={t('settings.motion.title')} checked={appearance.reduceMotion} onCheckedChange={(v) => setAppearance({ ...appearance, reduceMotion: v })} />
        </Row>
      </Section>
    </div>
  );
}

const isApple = () => typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);

export function KeybindingsPane() {
  const t = useT();
  const prefs = useAccountPreferences();
  const mod = isApple() ? '⌘' : 'Ctrl';
  const shift = isApple() ? '⇧' : 'Shift';
  const alt = isApple() ? '⌥' : 'Alt';
  const enterSends = prefs.sendKey === 'enter';
  const groups: { id: string; title: string; rows: [string, string][] }[] = [
    { id: 'global', title: t('settings.keys.global'), rows: [
      [t('settings.keys.searchChats'), `${mod}+K`],
      [t('settings.keys.newChat'), `${mod}+${shift}+O`],
      [t('settings.keys.openSettings'), `${mod}+,`],
      [t('chat.engine.name'), `${mod}+${shift}+E`],
      [t('settings.keys.showShortcuts'), `${mod}+/ · ?`],
      [t('settings.keys.switchWorkspace'), `${alt}+1–3`],
    ] },
    { id: 'chat', title: t('settings.keys.chat'), rows: [
      [t('settings.keys.send'), enterSends ? 'Enter' : `${mod}+Enter`],
      [t('settings.keys.newline'), enterSends ? `${shift}+Enter` : 'Enter'],
    ] },
    { id: 'settings', title: t('settings.keys.settings'), rows: [
      [t('settings.keys.searchPages'), '/'],
      [t('settings.keys.close'), 'Esc'],
    ] },
  ];
  return (
    <div data-keybindings-pane="" className="flex flex-col gap-6">
      <p className="text-sm text-fg-muted">{t('settings.keys.hint')}</p>
      {groups.map((g) => (
        <Section key={g.id} title={g.title}>
          {g.rows.map(([label, keys]) => (
            <Row key={label} label={label}><kbd data-keys="" className="rounded-md bg-field px-2 py-1 font-mono text-xs text-fg">{keys}</kbd></Row>
          ))}
        </Section>
      ))}
      <p className="text-xs text-fg-subtle">{t('settings.keys.yourSendKey')}</p>
    </div>
  );
}

export function AboutPane() {
  const t = useT();
  const [served, setServed] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    void fetch(`/version.json?_=${Date.now()}`, { cache: 'no-store' }).then((r) => (r.ok ? r.json() : null)).then((d: { version?: string } | null) => { if (live) setServed(typeof d?.version === 'string' ? d.version : ''); }).catch(() => { if (live) setServed(''); });
    return () => { live = false; };
  }, []);
  return (
    <div data-about-pane="" className="flex flex-col gap-6">
      <p className="text-sm text-fg-muted">{t('settings.about.hint')}</p>
      <Section title="Noevia">
        <Row label={t('settings.about.build')}><code data-about-build="" className="text-sm text-fg-muted">{(typeof __NOEVIA_BUILD__ !== 'undefined' && __NOEVIA_BUILD__) || t('settings.about.unknown')}</code></Row>
        <Row label={t('settings.about.server')} hint={t('settings.about.serverHint')}><code data-about-served="" className="text-sm text-fg-muted">{served === null ? '…' : served || t('settings.about.unknown')}</code></Row>
      </Section>
      <Section title={t('settings.about.licenses')} hint={t('settings.about.licensesHint')}>
        <ul data-notices="" className="flex flex-col gap-1">
          {[...NOTICES, { ...T3_NOTICE }].map((n) => (
            <li key={n.name} className="flex items-baseline justify-between gap-3 rounded-lg bg-surface px-3 py-2 text-sm">
              <span className="min-w-0 flex-1"><span className="text-fg">{n.name}</span> <span className="text-xs text-fg-subtle">{n.holder}</span></span>
              <span className="shrink-0 text-xs text-fg-muted">{n.license}</span>
            </li>
          ))}
        </ul>
        <details className="rounded-lg bg-surface p-3">
          <summary className="cursor-pointer text-sm text-fg">{t('settings.about.showText')}: {T3_NOTICE.name}</summary>
          <pre data-t3-licence="" className="mt-2 overflow-x-auto whitespace-pre-wrap text-xs text-fg-muted">{T3_MIT_TEXT}</pre>
        </details>
      </Section>
    </div>
  );
}

export function ArchivePane() {
  const t = useT();
  const ws = useOptionalWorkspace();
  const chats = ws?.chats ?? [];
  const loaded = ws?.loaded ?? false;
  const patchChat = ws?.patchChat ?? (async () => {});
  const [failed, setFailed] = useState(false);
  const archived = chats.filter((c) => c.archived);
  const restore = async (c: (typeof archived)[number]) => {
    setFailed(false);
    try { await patchChat(c, restorePatch()); } catch { setFailed(true); }
  };
  return (
    <div data-archive-pane="" className="flex flex-col gap-4">
      <p className="text-sm text-fg-muted">{t('settings.archive.hint')}</p>
      {failed && <p role="status" className="text-sm text-warning">{t('settings.archive.failed')}</p>}
      {loaded && archived.length === 0 && <p data-archive-empty="" className="text-sm text-fg-muted">{t('settings.archive.empty')}</p>}
      {archived.length > 0 && (
        <>
          <p data-archive-count="" className="text-xs text-fg-subtle">{t('settings.archive.count', { count: archived.length })}</p>
          <ul className="flex flex-col gap-1">
            {archived.map((c) => (
              <li key={c.id} data-archived-chat={c.id} className="flex items-center gap-3 rounded-lg bg-surface px-3 py-2">
                <span className="min-w-0 flex-1"><span className="block truncate text-sm text-fg">{c.title || t('settings.archive.untitled')}</span><span className="text-xs text-fg-subtle">{shortAge(c.updatedAt)}</span></span>
                <Button size="sm" variant="outline" aria-label={t('settings.archive.restoreNamed', { title: c.title || t('settings.archive.untitled') })} onClick={() => void restore(c)}><ArchiveRestore strokeWidth={1.75} /> {t('settings.archive.restore')}</Button>
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}
