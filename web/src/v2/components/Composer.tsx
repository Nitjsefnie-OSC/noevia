import { useRef, type ReactNode, type RefObject } from 'react';
import { ArrowUp, CornerDownRight, FileText, Square, FolderOpen, Globe, ListPlus, Paperclip, Plug, Plus, Wrench } from 'lucide-react';
import { useWebChip } from '../data/web-chip';
import { useLoopAdapter, useLoopDepth } from '../data/loop-depth';
import { activeModelName } from '../lib/active-model';
import { LoopDepthSwitch } from './LoopDepthSwitch';
import { go } from '../shell/routes';
import { cn } from '../lib/utils';
import { Button } from './ui/button';
import { Textarea } from './ui/textarea';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from './ui/dropdown-menu';
import { ModelPicker, type ChatModelProp } from './ModelPicker';
import type { Project } from '../../shared/types';
import { composerKeyAction, useAccountPreferences } from '../../shared/user-preferences';
import '../i18n/common';
import '../i18n/chat';
import { useT } from '../i18n';
import { sendHint, steerHint } from '../i18n/hints';
import { useShowUnfinished } from '../lib/unfinished';
import { useShell } from '../shell/shell-context';
import { UploadList } from './UploadList';
import { Later, lazyNamed } from '../shell/lazy';
const ProjectUploadStrip = lazyNamed(() => import('../surfaces/ProjectFiles'), 'ProjectUploadStrip');
import { ComposerChips } from './AttachmentChips';
import type { ChatAttachments } from '../data/chat-attachments';
import { attachWhere, clipboardFiles, pastedName, pictureCapNote } from '../lib/chat-attach';
import { useDraft } from '../data/chat-draft';
import { SkillPinSelect } from './SkillPin';
import type { SkillPinOption } from '../../shared/skill-pin-options';

interface Props {
  placeholder?: string;
  onSend?: (text: string, turn?: { files: string[]; turnImageIds: string[] }) => void;
  /** A chat's files and pictures: the attach button, paste, chips and progress. Without it (project page, Agents) nothing is attached here. */
  attachments?: ChatAttachments;
  /** G5: a strip fused to the composer's top edge (Agents: choose project). */
  topBar?: ReactNode;
  /** Extra chips on the left of the footer (Agents: approval chip). */
  chips?: ReactNode;
  /** Inline content above the text box (Agents: first-message harness chooser). */
  inline?: ReactNode;
  showModel?: boolean;
  /** noevia-rs#924: the Web chip for the chat this composer sends to (its id and project, or null for home). Without it no chip shows. */
  webChat?: { chatId: string; home: string | null };
  /** While a reply streams, Send becomes Stop (legacy ChatView parity). */
  streaming?: boolean;
  onStop?: () => void;
  /** Something else (a compaction) is working on the chat: sending waits. */
  busy?: boolean;
  /** The open chat's project: the model picker saves to it (free chats follow the routing default). */
  project?: Project | null;
  /** #223: a free chat's own model choice (the `perChatModel` feature is on). Without it a free chat follows the routing default and its list is read-only. */
  chatModel?: ChatModelProp;
  /** C28: pin one skill to the next message (a project chat with reviewed skills). Without options nothing shows. */
  skillPin?: { options: SkillPinOption[]; value: string; onChange: (value: string) => void };
  /** C23: where the half-typed message is kept (a chat's id). Without it nothing is kept. */
  draftKey?: string;
  /** Optional ref to focus the message textarea programmatically (e.g., after clearing the queue strip). */
  textareaRef?: RefObject<HTMLTextAreaElement | null>;
  /** Optional content rendered directly above the composer card (such as the queued-messages strip). */
  aboveBox?: ReactNode;
  /** Queue the drafted message for after the active reply (feature-flagged). Return false to keep draft text. */
  onQueue?: (text: string) => Promise<boolean> | boolean;
  /** Steer the active reply right away (feature-flagged). Return false to keep draft text. */
  onSteer?: (text: string) => Promise<boolean> | boolean;
  /** Disables queue/steer submits while a queue mutation is already in flight. */
  steerQueueBusy?: boolean;
  /** Optional hook run right before onStop (e.g., pausing queued auto-drain). */
  onBeforeStop?: () => void;
  className?: string;
}

/** C2 composer: 14px box, chip row underneath, quiet model text, G4 round send. No stub voice button (NEON §2 cut list). */
export function Composer({ placeholder, onSend, topBar, aboveBox, chips, inline, showModel = true, webChat, streaming = false, onStop, busy = false, project = null, chatModel, attachments, draftKey, textareaRef, skillPin, onQueue, onSteer, steerQueueBusy = false, onBeforeStop, className }: Props) {
  const t = useT();
  const { text, setText, clear: clearText } = useDraft(draftKey);
  const { sendKey } = useAccountPreferences();
  const unfinished = useShowUnfinished();
  const { openSettings } = useShell();
  const fileInput = useRef<HTMLInputElement>(null);
  // Chats with a queue or steer submit on its way, by draft key: this composer stays mounted when another chat opens.
  const submittingRef = useRef(new Set<string>());
  const textRef = useRef(text);
  textRef.current = text;
  const draftKeyRef = useRef(draftKey);
  draftKeyRef.current = draftKey;

  const isApple = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(
    (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData?.platform
    || navigator.platform
    || navigator.userAgent,
  );
  const hasStagedAttachments = (attachments?.items.length ?? 0) > 0;
  const showSteerQueueActions = streaming && Boolean(onQueue || onSteer);

  const send = () => {
    const message = text.trim();
    // web#369: a steer stops the reply before it sends, so the box looks idle meanwhile. A second Enter or click must not send it again.
    if (!message || streaming || busy || attachments?.busy || steerQueueBusy || submittingRef.current.has(draftKey ?? '')) return;
    const turn = attachments?.take();
    onSend?.(message, turn);
    clearText();
  };

  const submitDuringStream = async (action: ((msg: string) => Promise<boolean> | boolean) | undefined) => {
    const submittedText = text;
    const submittedKey = draftKey;
    const message = submittedText.trim();
    const flight = submittedKey ?? '';
    if (!action || !message || busy || hasStagedAttachments || attachments?.busy || steerQueueBusy || submittingRef.current.has(flight)) return;
    submittingRef.current.add(flight);
    try {
      const ok = await action(message);
      if (ok !== false && draftKeyRef.current === submittedKey && textRef.current === submittedText) {
        clearText();
      }
    } finally {
      submittingRef.current.delete(flight);
    }
  };

  const steerTitle = hasStagedAttachments ? t('chat.queue.attachmentsDisabled') : steerHint(t, isApple);
  const queueTitle = hasStagedAttachments ? t('chat.queue.attachmentsDisabled') : t('chat.queue.hint');
  const streamActionsDisabled = !text.trim() || busy || hasStagedAttachments || !!attachments?.busy || steerQueueBusy;

  return (
    <div className={cn('flex w-full flex-col', className)}>
      {aboveBox}
      {topBar && (
        <div className="mx-3 flex items-center gap-2 rounded-t-lg bg-surface px-3 py-1.5 text-xs text-fg-muted">
          {topBar}
        </div>
      )}
      <div className="composer forced-outline @container">
        {inline}
        {project && !attachments && <Later fallback={null}><ProjectUploadStrip project={project} inputRef={fileInput} /></Later>}
        {attachments && (
          <>
            <input ref={fileInput} type="file" multiple hidden aria-label={t('chat.composer.chooseFiles')} onChange={(e) => { const chosen = Array.from(e.target.files || []); e.target.value = ''; void attachments.addFiles(chosen); }} />
            <ComposerChips items={attachments.items} inProject={!!attachments.inProject} disabled={attachments.busy} onRemove={(n) => void attachments.remove(n)} />
            <UploadList rows={attachments.rows} onClear={attachments.clearRows} />
            {attachments.error && <p role="alert" className="text-sm text-danger">{attachments.error}</p>}
            {attachments.items.length > 0 && <p className="text-xs text-fg-subtle">{pictureCapNote(attachments.items) ?? attachWhere(attachments.inProject)}</p>}
          </>
        )}
        <Textarea
          ref={textareaRef}
          value={text}
          onChange={(e) => setText(e.target.value)}
          onPaste={attachments ? (e) => {
            // A screenshot or copied file is attached; pasted text goes into the box as usual.
            const files = clipboardFiles(e.clipboardData);
            if (!files.length || streaming) return;
            e.preventDefault();
            void attachments.addFiles(files.map((f) => { const name = pastedName(f); return name === f.name ? f : new File([f], name, { type: f.type }); }));
          } : undefined}
          onKeyDown={(e) => {
            if (showSteerQueueActions) {
              if (e.key === 'Enter' && e.altKey && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.nativeEvent.isComposing && onSteer) {
                e.preventDefault();
                if (!e.repeat) void submitDuringStream(onSteer);
                return;
              }
              if (!e.altKey && onQueue && composerKeyAction({ key: e.key, shiftKey: e.shiftKey, metaKey: e.metaKey, ctrlKey: e.ctrlKey, isComposing: e.nativeEvent.isComposing }, sendKey) === 'send') {
                e.preventDefault();
                void submitDuringStream(onQueue);
                return;
              }
              return;
            }
            // The account's send key (Settings → Account): Enter, or ⌘/Ctrl+Enter with Enter adding a line.
            if (composerKeyAction({ key: e.key, shiftKey: e.shiftKey, metaKey: e.metaKey, ctrlKey: e.ctrlKey, isComposing: e.nativeEvent.isComposing }, sendKey) === 'send') {
              e.preventDefault();
              send();
            }
          }}
          placeholder={placeholder ?? t('chat.composer.placeholder')}
          aria-label={t('chat.composer.message')}
          title={sendHint(t, sendKey, isApple)}
          rows={1}
          className="max-h-96 max-md:max-h-composer-mobile max-md:overflow-y-auto px-0.5"
        />
        {webChat && <LoopDepthRow chatId={webChat.chatId} model={activeModelName(chatModel?.choice ?? null, project)} />}
        <div className={showSteerQueueActions ? 'comp-row flex-wrap justify-between gap-y-1 @lg:flex-nowrap' : 'comp-row'}>
          <div className={showSteerQueueActions ? 'flex min-w-0 flex-1 flex-nowrap items-center gap-0 @lg:gap-1.5 max-md:shrink-0 max-md:basis-auto' : 'flex min-w-0 flex-1 flex-nowrap items-center gap-0 @lg:gap-1.5'}>
          {attachments && (
            <button type="button" className="icon-btn" aria-label={t('chat.composer.attach')} title={t('chat.composer.attachHint')} disabled={streaming || attachments.busy} onClick={() => fileInput.current?.click()}>
              <Paperclip className="i" strokeWidth={1.6} />
            </button>
          )}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <button type="button" className="icon-btn" aria-label={t('chat.composer.add')}><Plus className="i" strokeWidth={1.6} /></button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="start">
              {project && attachments && (
                <>
                  <DropdownMenuItem onSelect={() => go('projects', project.id)}><FolderOpen /> {t('chat.composer.projectFiles')}</DropdownMenuItem>
                  <DropdownMenuSeparator />
                </>
              )}
              {project && !attachments && (
                <>
                  {/* In a project the files go into the project, where every chat in it can read them. */}
                  <DropdownMenuItem onSelect={() => fileInput.current?.click()}><Paperclip /> {t('chat.composer.addToProject')}</DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => go('projects', project.id)}><FolderOpen /> {t('chat.composer.projectFiles')}</DropdownMenuItem>
                  <DropdownMenuSeparator />
                </>
              )}
              {unfinished ? (
                <>
                  {/* Outside a project nothing can be attached yet: shown disabled (switch ON only) so nothing here is a dead click. */}
                  {!project && !attachments && <DropdownMenuItem disabled title="Open a project to add files"><Paperclip /> Add files</DropdownMenuItem>}
                  {!project && <DropdownMenuItem disabled title="Not available in v2 yet"><FolderOpen /> Project context</DropdownMenuItem>}
                  <DropdownMenuItem disabled title="Not available in v2 yet"><FileText /> From the vault</DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => go('agents', 'access')}><Wrench /> Tools</DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem onSelect={() => go('agents', 'access')}><Plug /> Connectors (MCP)…</DropdownMenuItem>
                </>
              ) : (
                // Normal view: only what works. Storage, ChatGPT and providers are managed in Settings.
                <DropdownMenuItem onSelect={() => openSettings('Integrations')}><Plug /> {t('chat.composer.toolsConnections')}</DropdownMenuItem>
              )}
            </DropdownMenuContent>
          </DropdownMenu>
          {webChat && <WebChip chatId={webChat.chatId} home={webChat.home} />}
          {skillPin && <SkillPinSelect options={skillPin.options} value={skillPin.value} onChange={skillPin.onChange} disabled={streaming || busy} />}
          {chips}
          </div>
          <div className={showSteerQueueActions ? 'ml-auto flex min-w-0 shrink-0 items-center gap-0.5 @lg:gap-1.5' : 'flex min-w-0 shrink items-center gap-0.5 @lg:gap-1.5'}>
          {showModel && <ModelPicker project={project} chatModel={chatModel} />}
          {streaming ? (
            showSteerQueueActions ? (
              <div className="flex items-center gap-1">
                {onSteer && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    aria-label={t('chat.steer.send')}
                    title={steerTitle}
                    disabled={streamActionsDisabled}
                    onClick={() => void submitDuringStream(onSteer)}
                  >
                    <CornerDownRight strokeWidth={2} />
                    <span className="hidden @sm:inline">{t('chat.steer.action')}</span>
                  </Button>
                )}
                {onQueue && (
                  <Button
                    type="button"
                    variant="brand"
                    size="sm"
                    aria-label={t('chat.queue.add')}
                    title={queueTitle}
                    disabled={streamActionsDisabled}
                    onClick={() => void submitDuringStream(onQueue)}
                  >
                    <ListPlus strokeWidth={2} />
                    <span className="hidden @sm:inline">{t('chat.queue.action')}</span>
                  </Button>
                )}
                <button type="button" className="send stop" aria-label={t('chat.composer.stop')} onClick={onStop} onClickCapture={onBeforeStop}>
                  <Square className="i s fill-current" strokeWidth={2} />
                </button>
              </div>
            ) : (
              <button type="button" className="send stop" aria-label={t('chat.composer.stop')} onClick={onStop}>
                <Square className="i s fill-current" strokeWidth={2} />
              </button>
            )
          ) : (
            <button type="button" className="send" aria-label={t('common.send')} onClick={send} disabled={!text.trim() || busy || !!attachments?.busy || steerQueueBusy}>
              <ArrowUp className="i s" />
            </button>
          )}
          </div>
        </div>
      </div>
    </div>
  );
}

/** The Deep Loop row: only when the model that will answer advertises a loop adapter; otherwise nothing is drawn (the switch is absent, not disabled). */
function LoopDepthRow({ chatId, model }: { chatId: string; model: string | null }) {
  const adapter = useLoopAdapter(model);
  const { depth, choose } = useLoopDepth(chatId, adapter);
  return adapter ? <LoopDepthSwitch adapter={adapter} depth={depth} onChange={choose} className="px-0.5" /> : null;
}

/** The Web chip: starts as the chat's saved setting and changes for this chat only (web-chip.ts). */
function WebChip({ chatId, home }: { chatId: string; home: string | null }) {
  const t = useT();
  const { on, toggle } = useWebChip(chatId, home);
  return (
    <button
      type="button"
      aria-pressed={on}
      aria-label={on ? t('chat.composer.webOn') : t('chat.composer.webOff')}
      title={on ? t('chat.composer.webOn') : t('chat.composer.webOff')}
      onClick={toggle}
      className={cn('chip-btn', on && 'on')}
    >
      <Globe className="i s" strokeWidth={1.6} />
      <span className="hidden @xs:inline">{t('chat.composer.web')}</span>
    </button>
  );
}
