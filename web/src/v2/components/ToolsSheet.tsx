import { useRef, useState } from 'react';
import { Lock, Wrench } from 'lucide-react';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle, DrawerTrigger } from './ui/drawer';
import { Popover, PopoverContent, PopoverTrigger } from './ui/popover';
import { Switch } from './ui/switch';
import { useIsMobile } from '../lib/use-mobile';
import { cn } from '../lib/utils';
import { useChatTools, type WebMode } from '../data/chat-tools';
import { toolboxCopy } from '../../shared/toolbox-copy';
import { t as sharedT } from '../../shared/i18n';
import { useShell } from '../shell/shell-context';
import '../i18n/chat';
import { useT } from '../i18n';

/** A row of choices where exactly one is picked (web search for this chat). */
function Choice<V extends string>({ label, value, options, onChange, disabled = false }: { label: string; value: V; options: { id: V; text: string }[]; onChange: (v: V) => void; disabled?: boolean }) {
  return (
    <div role="radiogroup" aria-label={label} aria-disabled={disabled || undefined} className={cn('inline-flex shrink-0 rounded-full bg-selected p-0.5 text-xs', disabled && 'opacity-75')}>
      {options.map((o) => (
        <button key={o.id} type="button" role="radio" aria-checked={o.id === value} data-choice={o.id} disabled={disabled} onClick={() => !disabled && onChange(o.id)}
          className={cn('h-7 rounded-full px-2.5 outline-none transition-colors duration-instant focus-visible:ring-2 focus-visible:ring-ring phone:min-h-touch phone:min-w-touch pointer-coarse:min-h-touch pointer-coarse:min-w-touch disabled:cursor-not-allowed', o.id === value ? 'bg-surface font-medium text-fg shadow-raised' : 'text-fg-muted hover:text-fg')}>{o.text}</button>
      ))}
    </div>
  );
}

function Row({ title, hint, children }: { title: string; hint?: string; children: React.ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-3 py-1.5">
      <div className="min-w-0"><p className="truncate text-sm">{title}</p>{hint && <p className="line-clamp-2 text-xs text-fg-muted">{hint}</p>}</div>
      {children}
    </div>
  );
}

/** The Tools sheet (L38 PR 7b). Standard tools: on, picked automatically, each can be switched off for good. Personal tools: off outside the Diary,
 *  kept on only when the person switches one on. Web search: automatic, or pinned on or off for this chat. The server decides what it offers; this only records choices. */
/** #3989: viewport collision padding for the desktop Tools popover.
 *  Top clears the 48 px top mode bar (`--topbar-h`) with breathing room so opening from the centred New chat
 *  composer never covers the top navigation; right/bottom/left keep the popover inside the viewport on Project pages too. */
export const DESKTOP_TOOLS_COLLISION_PADDING = { top: 56, right: 16, bottom: 16, left: 16 } as const;

export function ToolsSheet({ chat }: { chat: { chatId: string; home: string | null } }) {
  const { chatId, home } = chat;
  const t = useT();
  const mobile = useIsMobile();
  const { openSettings } = useShell();
  const [open, setOpen] = useState(false);
  const sheetRef = useRef<HTMLDivElement>(null);
  const tools = useChatTools(chatId, home);
  const webOptions: { id: WebMode; text: string }[] = [{ id: 'auto', text: t('chat.tools.auto') }, { id: 'on', text: t('chat.tools.on') }, { id: 'off', text: t('chat.tools.off') }];
  const trigger = (
    <button type="button" data-control="tools" aria-label={t('chat.tools.title')} title={t('chat.tools.title')} aria-expanded={open} className={cn('chip-btn', tools.customised && 'on')}>
      <Wrench className="i s" strokeWidth={1.6} />
      <span className="hidden @xs:inline">{t('chat.tools.button')}</span>
    </button>
  );
  const body = !open ? null : (
    <div ref={sheetRef} tabIndex={-1} data-tools-sheet className="flex min-h-0 flex-1 flex-col overflow-hidden text-fg outline-none">
      <div data-tools-scroll className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto px-4 py-2.5">
        <section aria-label={t('chat.tools.thisChat')}>
          <h3 className="text-xs font-semibold text-fg">{t('chat.tools.thisChat')}</h3>
          <Row title={t('chat.tools.web')} hint={tools.webUnavailable ? undefined : t('chat.tools.webHint')}>
            <Choice label={t('chat.tools.web')} value={tools.webMode} options={webOptions} onChange={tools.setWebMode} disabled={tools.webUnavailable !== null} />
          </Row>
          {tools.webUnavailable && (
            <p data-web-blocked-note className="mt-0.5 mb-1 flex items-start gap-2 rounded-md bg-field px-2.5 py-2 text-xs leading-snug text-fg-muted">
              <Lock className="mt-0.5 size-3.5 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-hidden="true" />
              <span>{t(tools.webUnavailable === 'blocked' ? 'chat.tools.webBlocked' : 'chat.tools.webUnavailable')}</span>
            </p>
          )}
          {tools.savedWebOff && <button type="button" data-web-back-on className="text-xs underline underline-offset-2 text-fg-muted hover:text-fg" onClick={tools.webBackOn}>{t('chat.tools.webBackOn')}</button>}
        </section>
        {(tools.loading || tools.failed || tools.standard.length > 0 || tools.personal.length > 0) && (
          <h3 className="-mb-1 border-t border-border pt-2 text-xs font-semibold text-fg">{t('chat.tools.allChats')}</h3>
        )}
        {(tools.loading || tools.failed || tools.standard.length > 0) && (
          <section aria-label={t('chat.tools.standard')}>
            <h3 className="text-xs font-medium text-fg-muted">{t('chat.tools.standard')}</h3>
            <p className="text-xs text-fg-muted">{t('chat.tools.standardHint')}</p>
            {tools.loading && <p className="py-2 text-sm text-fg-muted">{t('chat.tools.loading')}</p>}
            {tools.failed && <p role="alert" className="py-2 text-sm text-fg-muted">{t('chat.tools.failed')}</p>}
            {tools.standard.map((b) => {
              const copy = toolboxCopy(sharedT, b);
              return (
                <Row key={b.id} title={copy.label} hint={copy.description}>
                  <Switch aria-label={copy.label} data-tool={b.id} checked={!tools.prefs.off.includes(b.id)} onCheckedChange={(v) => tools.setStandard(b.id, v)} />
                </Row>
              );
            })}
          </section>
        )}
        {tools.personal.length > 0 && (
          <section aria-label={t('chat.tools.personal')}>
            <h3 className="text-xs font-medium text-fg-muted">{t('chat.tools.personal')}</h3>
            <p className="text-xs text-fg-muted">{t('chat.tools.personalHint')}</p>
            {tools.personal.map((b) => {
              const copy = toolboxCopy(sharedT, b);
              return (
                <Row key={b.id} title={copy.label} hint={copy.description}>
                  <Switch aria-label={copy.label} data-tool={b.id} checked={tools.prefs.personal.includes(b.id)} onCheckedChange={(v) => tools.setPersonal(b.id, v)} />
                </Row>
              );
            })}
          </section>
        )}
        {tools.saveError && <p role="alert" className="text-xs text-danger">{t('chat.tools.saveFailed')}</p>}
      </div>
      <div data-tools-footer className="shrink-0 border-t border-border px-4 py-2">
        <button type="button" className="rounded-xs text-xs underline underline-offset-2 text-fg-muted outline-none hover:text-fg focus-visible:ring-2 focus-visible:ring-ring phone:tap pointer-coarse:tap" onClick={() => { setOpen(false); openSettings('Integrations'); }}>{t('chat.tools.manage')}</button>
      </div>
    </div>
  );
  if (mobile) {
    return (
      <Drawer open={open} onOpenChange={setOpen}>
        <DrawerTrigger asChild>{trigger}</DrawerTrigger>
        {/* F3: the drawer is modal and takes focus when it opens, so Tab does not walk through the page behind it. */}
        <DrawerContent aria-modal="true" onOpenAutoFocus={(e) => { e.preventDefault(); sheetRef.current?.focus(); }}>
          <DrawerTitle>{t('chat.tools.title')}</DrawerTitle>
          <DrawerDescription>{t('chat.tools.desc')}</DrawerDescription>
          {body}
        </DrawerContent>
      </Drawer>
    );
  }
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent
        side="top"
        align="start"
        avoidCollisions
        collisionPadding={DESKTOP_TOOLS_COLLISION_PADDING}
        className="flex w-96 flex-col overflow-hidden p-0"
        aria-label={t('chat.tools.title')}
      >
        <p className="shrink-0 border-b border-border px-4 py-2 text-sm font-medium">{t('chat.tools.title')}</p>
        {body}
      </PopoverContent>
    </Popover>
  );
}
