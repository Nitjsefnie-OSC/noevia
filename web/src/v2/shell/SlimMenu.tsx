import type { MouseEvent, ReactNode } from 'react';
import { BookOpen, Bot, Code2, Hourglass, LayoutGrid, MessageCircle, Settings, type LucideIcon } from 'lucide-react';
import { NovieSays, NovieSign } from '../components/NovieSign';
import { useEngineStats } from '../data/engine-status';
import { useQueueSize } from '../data/inference-queue';
import { useT } from '../i18n';
import { formatCount } from '../i18n/format';
import { surfaceLabel } from '../i18n/labels';
import { MODE_LABEL, useAgentLabel } from './ModeSwitch';
import type { ModeIntent } from './mode-intent';
import { useNovieHome } from './novie-home';
import '../i18n/chat';
import '../i18n/common';
import '../i18n/shell';
import './slim-menu.css';

export type MenuEntry = ModeIntent | 'make' | 'settings';
/** The id of the second menu, for `aria-controls`. */
export const SECOND_MENU_ID = 'v2-second-menu';

const ICON: Record<MenuEntry, LucideIcon> = { agent: Bot, classic: MessageCircle, code: Code2, diary: BookOpen, make: LayoutGrid, settings: Settings };
const HREF: Record<MenuEntry, string> = { agent: '#/agents', classic: '#/chat', code: '#/code', diary: '#/diary', make: '#/make', settings: '#/settings' };

function Item({ entry, label, current, onPage, menuOpen, onPick, children }: {
  entry: MenuEntry; label: string; current: boolean; onPage: boolean;
  /** Set only on the current entry when it has a second menu: whether that is out. */
  menuOpen?: boolean; onPick: (entry: MenuEntry) => void; children?: ReactNode;
}) {
  const Icon = ICON[entry];
  const hers = useNovieHome().on && entry === 'agent';
  return (
    // A real link, so a modified click opens the place in a new tab. A plain one goes there, or on the current entry slides its second menu out and back.
    <a
      href={HREF[entry]}
      className="slim-item"
      data-mode={entry}
      aria-current={current ? (onPage ? 'page' : 'true') : undefined}
      aria-expanded={menuOpen}
      aria-controls={menuOpen === undefined ? undefined : SECOND_MENU_ID}
      onClick={(e: MouseEvent) => {
        if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
        e.preventDefault();
        onPick(entry);
      }}
    >
      {hers ? <NovieSign /> : <Icon className="i" strokeWidth={1.6} aria-hidden />}
      <span>{label}</span>
      {hers && <NovieSays />}
      {children}
    </a>
  );
}

/**
 * The computer's one menu: Agents, Chat, Code, Diary and Make, with Settings at the foot. An entry is here only when this person can open it.
 * `current` is the place you are in; on a page that belongs to none (Projects apart) it is the one you came from (`onPage` false).
 */
export function SlimMenu({ modes, pending, current, onPage, menuOpen, needsYou, onPick }: {
  modes: readonly ModeIntent[]; pending: boolean; current: MenuEntry; onPage: boolean; menuOpen?: boolean; needsYou: number; onPick: (entry: MenuEntry) => void;
}) {
  const t = useT();
  const agentLabel = useAgentLabel();
  const stats = useEngineStats();
  const waiting = useQueueSize()?.waiting ?? 0;
  const label = (e: MenuEntry) => (e === 'make' ? t('shell.make.title') : e === 'settings' ? t('common.settings') : e === 'diary' || e === 'code' ? surfaceLabel(t, e) : t(e === 'agent' ? agentLabel : MODE_LABEL[e]));
  const item = (entry: MenuEntry, children?: ReactNode) => (
    <Item key={entry} entry={entry} label={label(entry)} current={current === entry} onPage={onPage} menuOpen={current === entry ? menuOpen : undefined} onPick={onPick}>{children}</Item>
  );
  const engine = !stats ? 'unknown' : stats.up === false ? 'down' : 'up';
  return (
    <nav className="slim-menu print:hidden" aria-label={t('shell.mode.label')} data-slim-menu="">
      {/* Until the server says whether Agents is on for this person its place is kept, empty, so the others do not move. */}
      {pending && !modes.includes('agent') && <span className="slim-item" data-waiting="" aria-hidden="true" />}
      {modes.map((m) => item(m, m === 'code' && needsYou > 0 ? <span className="sr-only">{t('rail.waiting', { count: needsYou })}</span> : undefined))}
      {item('make')}
      <span className="sp" />
      {waiting > 0 && (
        <span data-ai-busy="" role="status" title={t('chat.line.busyLabel', { n: formatCount(waiting) })} aria-label={t('chat.line.busyLabel', { n: formatCount(waiting) })} className="flex flex-none items-center justify-center gap-1 py-1 text-xs text-fg-muted">
          <Hourglass aria-hidden className="size-3.5" />{formatCount(waiting)}
        </span>
      )}
      {item('settings', <>
        <span className="slim-dot" data-state={engine} data-engine-light="" aria-hidden="true" />
        {engine !== 'unknown' && <span className="sr-only">{t(engine === 'down' ? 'rail.engineDown' : 'rail.engineIdle')}</span>}
      </>)}
    </nav>
  );
}
