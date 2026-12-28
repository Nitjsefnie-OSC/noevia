import { memo, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from 'react';
import {
  ArrowDown, CalendarDays, Check, Cloud, ChevronLeft, ChevronRight, Copy, Info, Lightbulb, Pencil, PenLine, Play, RotateCcw, Square, TriangleAlert, Wrench, type LucideIcon,
} from 'lucide-react';
import { askAtStart, metByHim } from '../lib/ask-at-start';
import { useRunFoot } from '../lib/run-foot';
import { cn } from '../lib/utils';
import { staggerStyle } from '../lib/motion';
import { Composer } from '../components/Composer';
import { QueueStrip } from '../components/QueueStrip';
import { useSteerQueue, type QueueSendHooks } from '../data/use-steer-queue';
import { isChatStreaming } from '../data/chat-streams';
import { AttachmentChips } from '../components/AttachmentChips';
import { ContextMeter } from '../components/ContextMeter';
import { useSkillPinOptions } from '../../shared/skill-pin-options';
import type { SkillPin } from '../../shared/api-contract';
import { ChatLinks } from '../components/ChatLinks';
import { EngineEnd, EngineLine } from '../components/EngineLine';
import { engineEnd, engineFirst, engineSays } from '../lib/engine-line';
import { LiveSteps, type CallParts } from '../components/LiveSteps';
import { mayUseDiary, replySteps, usedDiary } from '../lib/live-steps';
import { RouteWhy } from '../components/RouteWhy';
import { RouteBadge } from '../components/RouteBadge';
import { RouteFallbackNote } from '../components/RouteFallbackNote';
import { pausedNoteText, toolScopeText } from '../../shared/chat-labels';
import { replyWaitLine } from '../lib/queue-words';
import { toolLabel } from '../../shared/tool-copy';
import { END_THRESHOLD, keyLeavesEnd, wheelLeavesEnd, touchLeavesEnd, TOUCH_SLOP, reconcileScroll } from '../../shared/scroll-away';
import { t as sharedT, useT as useSharedT } from '../../shared/i18n';
import { replyFooterLine } from '../lib/reply-stats';
import { Later, lazyNamed } from '../shell/lazy';
const TaskCard = lazyNamed(() => import('../components/TaskCard'), 'TaskCard');
import { AllowMoreButton, ApprovalCard, ApproveButton, CallArguments, DenyButton } from '../components/ApprovalCard';
const PageSaveCard = lazyNamed(() => import('../components/PageSaveCard'), 'PageSaveCard');
const StoppedPageSaveNote = lazyNamed(() => import('../components/PageSaveCard'), 'StoppedPageSaveNote');
import { senderLabelText } from '../lib/sender-label';
import { answerCopy, transcriptCopy } from '../lib/transcript-copy';
import { isEmptyAnswer } from '../lib/reply-retry';
import { showDirectionControls } from '../../shared/visible-controls';
import { FrameChips } from '../components/FrameChips';
import { useChatFrame } from '../data/chat-frame';
import { useFeature } from '../data/features';
import { chatDestinations } from '../../shared/chat-frame';
import { useContextMeter } from '../data/context-meter';
import { AccountBy, AccountFreshNote } from '../components/AccountReply';
import { accountOfReply, answersElsewhere, pickedAccount } from '../lib/account-reply';
import { AccountEarlier } from '../components/AccountEarlier';
import { useEarlier } from '../data/earlier';
import { readDraft, writeDraft } from '../../shared/chat-drafts';
import { useChatAttachments, useFileDrop } from '../data/chat-attachments';
import { pastedName } from '../lib/chat-attach';
import { NoeviaMark } from '../components/NoeviaMark';
import { Button } from '../components/ui/button';
import { Popover, PopoverContent, PopoverTrigger } from '../components/ui/popover';
import { ScrollArea } from '../components/ui/scroll-area';
import { Textarea } from '../components/ui/textarea';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible';
import { SurfaceLayout } from '../shell/SurfaceLayout';
import { go, useFreshChatNonce, useSubroute } from '../shell/routes';
import { ASSISTANT_CHAT_PREFIX } from '../../shared/specialists-api';
import { ShellContext, useShell } from '../shell/shell-context';
import { useSession } from '../data/session';
import { fetchHealth, fetchInstalledModels } from '../../shared/api';
import { useModelsChanged } from '../../shared/models-changed';
import { useWorkspace } from '../data/workspace';
import { uid, useChat } from '../data/use-chat';
import { useFreshChatId } from '../data/use-fresh-chat';
import { useChatModelChoice, useProjectIsLocal, useProjectUsesDefaultProvider } from '../data/chat-model-choice';
import { isCloudModel } from '../lib/cloud-models';
import { isExternalSource, type ChatModelChoice } from '../lib/chat-model-choice';
import { peekProjectChat, takeProjectChat } from '../data/new-chat';
import { answerCount, branchCount } from '../../shared/transcript-variants';
import '../i18n/common';
import '../i18n/chat';
import { useT, type Translate } from '../i18n';
import { formatCount } from '../i18n/format';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { ReplyProse } from '../components/ReplyProse';
import { serverHas, serverHasMessage } from '../data/server-copy';
import { isResident } from '../../shared/model-residency';
import { isSystemModel } from '../../shared/model-system';
import { linkParts, parseSearchResults, publicRead, readableResult, sourceChips, webSources } from '../../shared/source-chips';
import { GenUi } from '../genui/Renderer';
import { specAsksQuestion, validateSpec } from '../genui/schema';
import type { Message, Project, ToolCallView } from '../../shared/types';

const SUGGESTION_ICON: Record<(typeof STARTERS)[number]['icon'], LucideIcon> = {
  explain: Lightbulb, write: PenLine, week: CalendarDays,
};

/** The mark wakes once per page load: not on every visit to a new chat, nor when the greeting is shown again after typing on a phone. */
let markWoke = false;
function Greet({ className, children }: { className: string; children: ReactNode }) {
  const [wake, setWake] = useState(() => !markWoke);
  useEffect(() => { markWoke = true; }, []);
  return <div className={className} data-wake={wake ? '' : undefined} onAnimationEnd={() => setWake(false)}>{children}</div>;
}

/** What a person sees on the chat home: generic starters. */
export const STARTERS = [
  { id: 's1', icon: 'explain', text: 'chat.starter.explain' },
  { id: 's2', icon: 'write', text: 'chat.starter.write' },
  { id: 's3', icon: 'week', text: 'chat.starter.week' },
] as const;

/** The hello of a new chat, and the line under it. "Back" is only said to somebody who has been here, "Me too" only while a chat model really is in memory.
 *  null is not known yet: room is kept for the line and nothing is said. */
export function greeting(t: Translate, name: string, been: boolean | null, awake: boolean | null, hour = new Date().getHours()): { hello: string; more: string } {
  const say = (is: boolean | null, line: 'chat.greeting.nightMore' | 'chat.greeting.back') => (is ? t(line) : is === null ? '\u00a0' : '');
  if (hour < 5) return { hello: t('chat.greeting.night', { name }), more: say(awake, 'chat.greeting.nightMore') };
  return { hello: t('chat.greeting.hey', { name }), more: say(been, 'chat.greeting.back') };
}

function CopyButton({ text, label }: { text: string | (() => string); label?: string }) {
  const t = useT();
  const [copied, setCopied] = useState(false);
  return (
    <Button variant="ghost" size="icon-sm" aria-label={copied ? t('common.copied') : label ?? t('common.copy')} onClick={() => {
      navigator.clipboard?.writeText(typeof text === 'string' ? text : text()).catch(() => {});
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    }}>
      {copied ? <Check className="text-success" /> : <Copy />}
    </Button>
  );
}

/** ‹ 2 / 3 › for stored answers (Regenerate) or versions (Edit & re-run). */
function Stepper({ kind, index, count, onPick, disabled }: { kind: 'answer' | 'version'; index: number; count: number; onPick: (n: number) => void; disabled?: boolean }) {
  const t = useT();
  if (count < 2) return null;
  // R5-2: the pager says what "2 / 2" means, to a screen reader (the group's name) and on hover.
  const place = t(kind === 'answer' ? 'chat.stepper.answerOf' : 'chat.stepper.versionOf', { index: index + 1, count });
  return (
    <span className="inline-flex shrink-0 items-center text-xs text-fg-subtle" role="group" aria-label={place}>
      <Button variant="ghost" size="icon-sm" aria-label={kind === 'answer' ? t('chat.stepper.previousAnswer') : t('chat.stepper.previousVersion')} disabled={disabled || index <= 0} onClick={() => onPick(index - 1)}><ChevronLeft /></Button>
      <span className="whitespace-nowrap tabular-nums" title={place}>{index + 1} / {count}</span>
      <Button variant="ghost" size="icon-sm" aria-label={kind === 'answer' ? t('chat.stepper.nextAnswer') : t('chat.stepper.nextVersion')} disabled={disabled || index >= count - 1} onClick={() => onPick(index + 1)}><ChevronRight /></Button>
    </span>
  );
}

const TOOL_STATUS = { running: 'chat.tool.running', pending: 'chat.tool.pending', done: 'chat.tool.done', denied: 'chat.tool.denied', stopped: 'chat.tool.stopped', error: 'chat.tool.error' } as const satisfies Record<NonNullable<ToolCallView['status']>, string>;

function ProvenanceNotes({ provenance }: { provenance: ToolCallView['provenance'] }) {
  const t = useT();
  if (!provenance?.length) return null;
  return (
    <>
      {provenance.map((p, i) => (
        <p key={i} role="note" data-testid="tool-approval-provenance" className="flex items-start gap-2 text-sm font-medium text-warning">
          <TriangleAlert className="mt-0.5 size-4 shrink-0" strokeWidth={2} aria-hidden /><span>{p.unchecked ? t('chat.approval.provenanceUnchecked') : t('chat.approval.provenance', { source: showDirectionControls(p.source || ''), field: showDirectionControls(p.field || '') })}</span>
        </p>
      ))}
    </>
  );
}

/** web#307: the addresses in a public read's result, as links a phone can open (new tab, no opener, http(s) only, the same rule as the
 *  Sources row). Each keeps its place in the text and wraps with it; on a phone its hit area grows to 44 px (`phone:tap`) without moving the lines. */
function LinkedText({ text }: { text: string }) {
  return (
    <>
      {linkParts(text).map((p, i) => p.href
        ? <a key={i} href={p.href} target="_blank" rel="noopener noreferrer" data-tool-link data-tap="own"
            className="phone:tap break-all underline underline-offset-2 hover:text-fg">{p.text}</a>
        : p.text)}
    </>
  );
}

/** web#307: a public read's result shows its addresses as links: a web search's JSON as the pages it found, the raw text (indented) one tap
 *  away and linked too; any other public result as its text with linked addresses. Every other tool's result stays plain text, since a
 *  private tool may name internal addresses (the Sources row's rule). */
function ToolResult({ call, result }: { call: ToolCallView; result: string }) {
  const t = useT();
  const linkable = publicRead(call);
  const pages = linkable ? parseSearchResults(result) : null;
  const [raw, setRaw] = useState(false);
  const text = linkable ? readableResult(result) : result;
  const rawText = <pre className="mt-2 max-h-64 overflow-auto whitespace-pre-wrap break-words font-mono text-xs text-fg">{linkable ? <LinkedText text={text} /> : text}</pre>;
  if (!pages) return rawText;
  return (
    <div className="mt-2 flex flex-col gap-1.5">
      <ul aria-label={t('chat.tool.pagesFound')} data-tool-pages className="flex flex-col gap-1">
        {pages.map((r) => (
          <li key={r.url} className="min-w-0">
            <a href={r.url} target="_blank" rel="noopener noreferrer" title={r.url} data-tool-page
              className="flex min-w-0 flex-col rounded-sm px-1 py-1 no-underline hover:bg-hover">
              <span className="truncate text-sm text-fg">{r.title}</span>
              <span className="truncate text-xs text-fg-subtle">{r.host}{r.snippet ? ` · ${r.snippet}` : ''}</span>
            </a>
          </li>
        ))}
      </ul>
      <button type="button" aria-expanded={raw} onClick={() => setRaw(!raw)} className="self-start text-xs text-fg-subtle underline underline-offset-2 hover:text-fg">
        {t(raw ? 'chat.tool.hideRaw' : 'chat.tool.showRaw')}
      </button>
      {raw && rawText}
    </div>
  );
}

const toolStatusText = (t: Translate, c: ToolCallView, ranOut: boolean): string => c.notRunReason === 'webOff' && c.status === 'stopped' ? t('chat.tool.notRunWebOff')
  : ranOut && c.status === 'denied' ? t('chat.genui.notAnswered') : t(TOOL_STATUS[c.status ?? 'done']);

/** What a tool call was asked and what came back, behind a tap on its row. */
function ToolCallBody({ c }: { c: ToolCallView }) {
  const t = useT();
  return (
    <>
      {c.notRunReason === 'webOff' && <p data-web-off-hint className="mb-2 rounded-sm bg-field px-2.5 py-1.5 text-xs leading-snug text-fg">{t('chat.tool.notRunWebOffHint')}</p>}
      {c.args && <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words font-mono text-xs text-fg-muted">{c.args}</pre>}
      {c.result && <ToolResult call={c} result={c.result} />}
    </>
  );
}

/** A page save that was under way when the reply stopped: whether it went through is not known, and its note says so. */
const stoppedPageSave = (c: ToolCallView): boolean => c.name === 'space_page_save' && c.status === 'stopped' && !c.notRun;

/** `ranOut`: nobody answered the cards of this reply in time, so its unapproved calls were not declined by anyone (#2968). */
export function ToolCalls({ calls, ranOut = false, onDecide }: { calls: ToolCallView[]; ranOut?: boolean; onDecide?: (approvalId: string, d: 'approve' | 'deny' | 'approve_all') => void }) {
  const t = useT();
  return (
    <ul aria-label={t('chat.toolsUsed')} className="flex flex-col gap-1">
      {calls.map((c, i) => {
        if (c.name === 'space_page_save' && c.status === 'pending') {
          return (
            <Later key={`${c.name}-${i}`} fallback={null}>
              <PageSaveCard call={c} onDecide={onDecide} provenanceNode={<ProvenanceNotes provenance={c.provenance} />} />
            </Later>
          );
        }
        if (c.status === 'pending' && c.approvalId && onDecide) {
          const id = c.approvalId;
          return (
            <ApprovalCard key={`${c.name}-${i}`} as="li" asks={id} title={<span title={c.name}>{toolLabel(sharedT, c.name)}{c.target ? ` · ${showDirectionControls(c.target)}` : ''}</span>}
              actions={<>
                <ApproveButton onClick={() => onDecide(id, 'approve')}>{t('chat.approval.approve')}</ApproveButton>
                <DenyButton onClick={() => onDecide(id, 'deny')}>{t('chat.approval.deny')}</DenyButton>
                {!c.once && <AllowMoreButton onClick={() => onDecide(id, 'approve_all')}>{t('chat.approval.allowChat')}</AllowMoreButton>}
              </>}>
              <CallArguments args={c.args} />
              <ProvenanceNotes provenance={c.provenance} />
            </ApprovalCard>
          );
        }
        const stoppedInFlightPageSave = stoppedPageSave(c);
        return (
          <li key={`${c.name}-${i}`} style={staggerStyle(i)} className="nv-list-item rounded-md bg-surface text-sm">
            <Collapsible>
              <CollapsibleTrigger className="group/tool flex w-full items-center gap-2 px-2.5 py-1.5 text-left text-fg-muted hover:text-fg">
                <Wrench className="size-3.5 shrink-0" strokeWidth={1.75} />
                <span className="min-w-0 flex-1 truncate text-xs" title={c.name}>{toolLabel(sharedT, c.name)}{c.target ? ` · ${c.target}` : ''}</span>
                <span className={cn('shrink-0 text-xs', c.status === 'pending' ? 'text-warning' : 'text-fg-subtle')}>{toolStatusText(t, c, ranOut)}</span>
                <ChevronRight className="size-3.5 shrink-0 transition-transform duration-sm ease-standard motion-reduce:transition-none group-data-[state=open]/tool:rotate-90" />
              </CollapsibleTrigger>
              <CollapsibleContent className="border-t border-border px-2.5 py-2">
                <ToolCallBody c={c} />
              </CollapsibleContent>
            </Collapsible>
            {stoppedInFlightPageSave && (
              <Later fallback={null}>
                <StoppedPageSaveNote call={c} />
              </Later>
            )}
            {c.status === 'pending' && c.provenance?.length ? <div className="flex flex-col gap-2 border-t border-border px-2.5 py-2"><ProvenanceNotes provenance={c.provenance} /></div> : null}
          </li>
        );
      })}
    </ul>
  );
}

/** C7: the chat is waiting for an answer that was asked before a reload, or in another tab or on another device. */
function WaitingApproval({ chat }: { chat: ChatApi }) {
  const t = useT();
  const w = chat.approvalsElsewhere;
  if (!w.waiting) return null;
  return (
    <section aria-label={t('chat.approval.waitingLabel')} className="flex flex-col gap-2">
      {w.cards.length > 0
        ? <>
            {w.cards.some((c) => c.status === 'pending') && <p role="status" className="text-sm text-fg-muted">{t('chat.approval.waitingNote')}</p>}
            <ToolCalls calls={w.cards} onDecide={(id, d) => void w.answer(id, d)} />
          </>
        : <p role="status" className="text-sm text-warning">{t('chat.approval.elsewhere')}</p>}
      {w.error && <p role="alert" className="text-sm text-danger">{w.error}</p>}
    </section>
  );
}

type ChatApi = ReturnType<typeof useChat>;

/** The model's reasoning: open while it thinks, folds itself away once the answer starts, and stays re-openable. */
export function ThinkingPanel({ m, live }: { m: { content?: string; reasoning?: string; reasoningMs?: number }; live: boolean }) {
  const t = useT();
  const thinking = live && !m.content;
  // Open while thinking and whenever no answer text exists (a reply that ended mid-thought shows its thoughts);
  // folded once the answer begins. The reader's own toggle wins from then on.
  const noAnswer = !m.content;
  const [open, setOpen] = useState(noAnswer);
  const touched = useRef(false);
  useEffect(() => { if (!touched.current) setOpen(noAnswer); }, [noAnswer]);
  return (
    <Collapsible open={open} onOpenChange={(v) => { touched.current = true; setOpen(v); }}>
      <CollapsibleTrigger className="group/think flex min-h-8 phone:min-h-touch items-center gap-1 text-sm text-fg-subtle hover:text-fg-muted">
        <ChevronRight className="size-3.5 transition-transform duration-sm ease-standard motion-reduce:transition-none group-data-[state=open]/think:rotate-90" />
        {thinking ? t('chat.thinking') : m.reasoningMs ? t.plural('chat.thoughtFor', Math.max(1, Math.round(m.reasoningMs / 1000))) : t('chat.thoughts')}
      </CollapsibleTrigger>
      <CollapsibleContent className="mt-1 border-l border-border pl-3 text-sm text-fg-muted"><MarkdownPreview text={m.reasoning ?? ''} /></CollapsibleContent>
    </Collapsible>
  );
}

/** The card a reply carries (plan §4.4, §5). With the `generativeUi` switch on it is drawn and can be answered while its reply is the last
 *  turn; once another turn follows, or the server closed it, it reads "Not answered". With the switch off it is its plain text.
 *  A spec that does not pass the check shows the text too. */
function ReplyCard({ m, last, live, chat }: { m: Message; last: boolean; live: boolean; chat: ChatApi }) {
  const t = useT();
  const ui = m.ui!;
  const drawable = ui.v === 1 && ui.spec !== undefined;
  // #342: a card this page does not draw (the switch is off) is unavailable here, not broken.
  const fallback = ui.fallback || (m.content ? undefined : t(drawable && !chat.genUi ? 'chat.ui.unavailable' : 'chat.ui.failed'));
  if (drawable && chat.genUi) {
    return <GenUi key={ui.uiId} uiId={ui.uiId} spec={ui.spec} fallback={fallback} untrusted={ui.untrusted}
      answer={m.uiAnswered} answerPending={m.uiAnswerPending} closed={m.uiClosed || (!last && !m.uiAnswered)} waiting={live} held={openApproval(m)}
      onAnswer={(answer, line) => chat.answerUi(m.id, answer, line)} />;
  }
  return fallback ? <div data-genui="fallback" dir="auto" className="whitespace-pre-wrap break-words text-sm text-fg-muted">{fallback}</div> : null;
}

/** A write tool of this reply still waits for the person: the reply's card cannot be answered before it. */
const openApproval = (m: Message) => !!m.toolCalls?.some((c) => c.status === 'pending');

/** What the chat's polite announcer says when a card arrives: one line, never the card's content. */
function cardAnnouncement(t: Translate, spec: unknown): string {
  const r = validateSpec(spec);
  if (!r.ok) return '';
  const types = r.spec.nodes.map((n) => n.type);
  if (types.some((x) => x === 'choices' || x === 'confirm' || x === 'form')) return t('chat.genui.announce.question');
  if (types.includes('chart')) return t('chat.genui.announce.chart');
  if (types.includes('table')) return t('chat.genui.announce.table');
  return t('chat.genui.announce.card');
}
/** Why the reply ended before an answer in words: a write the person declined, a card nobody answered in time, a check that paused it. */
export function PausedNote({ pause }: { pause: NonNullable<Message['paused']> }) {
  const t = useSharedT();
  return <p role="note" data-paused={pause.reason} className="break-words text-sm text-fg-muted">{pausedNoteText(t, pause)}</p>;
}
/** Waits of the engine itself (PR 2 words them in the same line). */
const ENGINE_WAITS: readonly string[] = ['loadingModel', 'waitingForModel', 'waitingEngine', 'loadingLongContext'];

export function AssistantMessage({ m, prev, last, arrive, chat, project, resetModel, contextLimit, diaryBefore = false, firstMessage = false, shorten }: { m: Message; /** This reply answers the chat's first message. */ firstMessage?: boolean; /** Shortens the chat and sends the message again; absent where that cannot help. */ shorten?: { busy: boolean; run: () => void }; /** An earlier reply of this chat used the Diary. */ diaryBefore?: boolean; prev?: Message; last: boolean; arrive?: boolean; chat: ChatApi; project?: Project | null; /** #223: takes this chat's own model choice away (shown when the server refused it). */ resetModel?: () => void; contextLimit?: number | null }) {
  const t = useT();
  // The tools' names and the note under a reply come from the shared texts: drawn again when those arrive.
  useSharedT();
  const shell = useContext(ShellContext);
  const openSettings = shell?.openSettings;
  const isMobile = shell?.isMobile ?? true;
  const live = last && chat.streaming;
  // Its card waits for the person right below: not "still writing".
  const atCard = !!m.keptRunning && chat.approvalsElsewhere.cards.some((c) => c.status === 'pending');
  const cutOff = !live && last && (m.interrupted || m.stopped);
  const answers = answerCount(prev);
  const [actionError, setActionError] = useState<string | null>(null);
  const fileSources = project && m.sources && m.sources.length > 0 ? sourceChips(m.sources, project.files) : [];
  const web = live ? [] : webSources(m.toolCalls);
  const ranOut = m.paused?.reason === 'unanswered' || m.paused?.reason === 'withdrawn';
  const steps = replySteps(m, { live, ranOut, thoughts: diaryBefore ? 'none' : mayUseDiary(m) ? 'word' : 'all', label: (name) => toolLabel(sharedT, name) });
  // One line only: while the reply waits for the engine, that line says so instead.
  // A question to the person goes before everything; then what only the engine can do; then the newest step.
  const asks = steps.some((s) => s.kind === 'asking' && s.state === 'open');
  const engineSaid = live && !m.content && !atCard && !asks && m.engine && (engineFirst(m.engine) || !steps.length) ? engineSays(m.engine, { firstMessage }) : null;
  const waitsForEngine = !!engineSaid || (!m.engine && (!!m.queue || (!!m.processingStatus && ENGINE_WAITS.includes(m.processingStatusId ?? ''))));
  const stepping = live && !m.content && steps.length > 0 && !waitsForEngine;
  const ended = live ? null : engineEnd(m.engine, { failed: !!m.error, saved: serverHasMessage(chat.chatId, prev), canShorten: last && !!shorten });
  const cards = m.toolCalls?.filter((c) => c.status === 'pending' || stoppedPageSave(c)) ?? [];
  const callParts: CallParts = {
    status: (c) => toolStatusText(t, c, ranOut),
    body: (c) => <>
      <p className="mb-1 text-xs text-fg-subtle" title={c.name}>{toolLabel(sharedT, c.name)}{c.target ? ` · ${showDirectionControls(c.target)}` : ''}</p>
      <ToolCallBody c={c} />
    </>,
  };
  const account = accountOfReply(m);
  return (
    <div className={arrive ? 'msg-a group flex min-w-0 flex-col gap-2 nv-msg-in' : 'msg-a group flex min-w-0 flex-col gap-2'} data-role="assistant" data-arrive={arrive ? 'true' : undefined} data-streaming={live ? 'true' : undefined}>
      {account ? <AccountBy by={account} /> : !isMobile && <div className="msg-by" aria-hidden="true"><NoeviaMark className="logo" />noevia</div>}
      {engineSaid && <EngineLine view={m.engine!} said={engineSaid} since={m.at} />}
      {!(live && !m.content && waitsForEngine) && <LiveSteps steps={steps} live={live} last={last} alone={!live && !m.content && !!m.reasoning} running={stepping} parts={callParts}
        thought={(text) => <div className="text-sm text-fg-muted"><MarkdownPreview text={text} /></div>}
        note={m.toolCalls?.some((c) => c.notRunReason === 'webOff') ? t('chat.tool.notRunWebOff') : null} />}
      {/* What asks something of the person, or says what they must know, is never folded away. */}
      {cards.length > 0 && <ToolCalls calls={cards} ranOut={ranOut} onDecide={(id, d) => void chat.decideTool(m.id, id, d).catch(() => setActionError(t('chat.approval.sendFailed')))} />}
      {!live && !m.error && m.paused && m.paused.reason !== 'stopped' && <PausedNote pause={m.paused} />}
      {actionError && <p role="alert" className="text-sm text-danger">{actionError}</p>}
      {m.coworkTask && <Later><TaskCard task={m.coworkTask} disabled={chat.streaming} onRetry={() => { if (prev) chat.rerunTask(prev.content, m.coworkTask!.repository); }} /></Later>}
      {m.routePending && (
        <div className="flex flex-col gap-2 rounded-md p-3 text-sm bg-warning/10">
          <span>{t('chat.routing.sensitive')}</span>
          <span className="flex gap-2">
            <Button size="sm" variant="secondary" onClick={() => void chat.decideRouting(m.id, m.routePending!.id, 'local').catch(() => setActionError(t('chat.routing.decideError')))}>{t('chat.routing.keepLocal')}</Button>
            <Button size="sm" variant="ghost" onClick={() => void chat.decideRouting(m.id, m.routePending!.id, 'cloud').catch(() => setActionError(t('chat.routing.decideError')))}>{t('chat.routing.sendCloud')}</Button>
          </span>
        </div>
      )}
      {!live && !cutOff && isEmptyAnswer(m) && (
        <div className="flex flex-wrap items-center gap-2 text-sm text-fg-muted">
          <span className="flex-1">{m.reasoning ? t('chat.noAnswerThinking') : t('chat.noAnswer')}</span>
          {last && <Button size="sm" variant="secondary" onClick={() => chat.retry(m.id)}><RotateCcw /> {t('chat.retry')}</Button>}
        </div>
      )}
      {live && !atCard && !m.content && !stepping && !m.engine && !m.routePending && <p role="status" data-kept-running={m.keptRunning ? 'true' : undefined} data-queue={m.queue ? m.queue.state : undefined} data-wait={m.queue ? undefined : m.processingStatusId} className={cn('text-sm motion-safe:animate-pulse', m.processingStatusId ? 'text-fg-muted' : 'text-fg-subtle')}>{replyWaitLine(t, m) || t('chat.waitingModel')}</p>}
      {m.content && (m.error ? <div className="whitespace-pre-wrap break-words text-prose text-fg">{m.content}{live && <span aria-hidden="true" data-streaming-caret="" className="nv-caret" />}</div> : <ReplyProse text={m.content} live={live} />)}
      {/* web#301: the reply so far of a turn the server is still writing; the saved reply replaces it when it lands. */}
      {live && !atCard && m.keptRunning && m.content && <p data-kept-running="true" className="text-sm text-fg-subtle motion-safe:animate-pulse">{t('chat.keptRunning')}</p>}
      {m.ui && !m.error && <ReplyCard m={m} last={last} live={live} chat={chat} />}
      {!m.error && (fileSources.length > 0 || web.length > 0) && (
        <div role="group" aria-label={t('chat.sources')} className="flex flex-wrap items-center gap-1.5 text-xs text-fg-subtle">
          <span aria-hidden>{t('chat.sources')}</span>
          {fileSources.map((c) => (
            <span key={c.file} title={c.snippet ? `${c.path}\n${c.snippet}` : c.path} className={cn('rounded-full px-2 py-0.5 text-fg-muted bg-field', c.available ? '' : 'line-through')}>{c.label}</span>
          ))}
          {/* R5-3: the pages a web search read, as links; the full address is the tooltip. On a phone the chip keeps its size and grows only its hit area. */}
          {web.map((w) => (
            <a key={w.url} href={w.url} target="_blank" rel="noopener noreferrer" title={w.url} data-web-source data-tap="own" className="phone:tap rounded-full px-2 py-0.5 text-fg-muted no-underline bg-field hover:text-fg">{w.label}</a>
          ))}
        </div>
      )}
      {/* R5-1: a note from the server about how this reply was made (thinking cut at its budget, tools off…) is a small notice after the answer,
          never a line that reads as the answer's first sentence. */}
      {m.warning && (
        <p role="note" data-reply-notice className="flex items-start gap-1.5 text-xs text-fg-muted">
          <Info aria-hidden className="mt-px size-3.5 shrink-0 text-warning" strokeWidth={1.75} />
          <span className="min-w-0">{m.warning}</span>
        </p>
      )}
      {ended && (m.error || last) && <EngineEnd said={ended} busy={ended.action === 'shorten' && shorten?.busy} onAction={!last ? undefined : ended.action === 'shorten' ? shorten?.run : ended.action === 'goOn' ? chat.continueReply : () => chat.retry(m.id)} />}
      {m.error && !ended && (
        <div role="alert" className="flex flex-wrap items-center gap-2 rounded-md px-3 py-2 text-sm text-danger bg-danger/10">
          <span className={cn('flex-1', m.failureAction && 'basis-full')}>{m.failure || m.content || t('chat.replyFailed')}</span>
          {/* #3505: every saved Automatic role names a model that is gone: the way out is Settings, where the roles are chosen. */}
          {m.failureAction === 'auto-roles' && openSettings && <Button size="sm" variant="secondary" onClick={() => openSettings('Engine')}>{t('chat.route.fallback.choose')}</Button>}
          {/* #223: the server refused this chat's own model: the way out is Auto, or the project's setting in a project chat. */}
          {m.failureAction === 'chat-model' && resetModel && <Button size="sm" variant="secondary" onClick={resetModel}>{project ? t('chat.failure.useProjectDefault') : t('chat.failure.useAuto')}</Button>}
          {last && <Button size="sm" variant="secondary" onClick={() => chat.retry(m.id)}><RotateCcw /> {t('chat.retry')}</Button>}
        </div>
      )}
      {cutOff ? (
        <div data-stopped={m.stopped ? 'true' : undefined} className="flex flex-wrap items-center gap-2 rounded-md bg-field px-3 py-2 text-sm text-fg-muted">
          <span className="flex flex-1 items-center gap-1.5">
            {m.stopped && <Square aria-hidden className="size-3 shrink-0 fill-current text-fg-subtle" />}
            {/* Round 1 bug 5: a reply stopped before any text says so plainly instead of leaving an empty bubble. */}
            <span>
              {m.stopped ? t(m.content ? 'chat.stoppedByYou' : 'chat.stoppedBeforeAnswer') : t(m.content ? 'chat.interrupted.note' : 'chat.interrupted.noteEmpty')}
              {/* Only when the server's own copy has your message and this answer. */}
              {serverHas(chat.chatId, prev, m) && <> <span data-kept-safe="">{t(m.stopped ? 'chat.stoppedKept' : 'chat.interrupted.safe')}</span></>}
            </span>
          </span>
          <Button size="sm" variant="secondary" onClick={() => chat.retry(m.id)}><RotateCcw /> {t('chat.interrupted.retry')}</Button>
          {m.content && <Button size="sm" variant="secondary" onClick={chat.continueReply}><Play /> {t('chat.interrupted.continue')}</Button>}
        </div>
      ) : !live && m.stopped && (
        <p data-stopped="true" className="flex items-center gap-1.5 text-xs text-fg-muted">
          <Square aria-hidden className="size-3 shrink-0 fill-current text-fg-subtle" />
          <span>{t('chat.stoppedByYou')}</span>
        </p>
      )}
      {account && last && !live && !m.error && <AccountFreshNote by={account} />}
      {!live && !m.error && <RouteFallbackNote reply={m} />}
      {m.routingDecision && !live && !m.error && <RouteWhy decision={m.routingDecision} noteShownBelow />}
      {m.routeTarget && !m.error && <RouteBadge target={m.routeTarget} />}
      {/* Plan 2026-12-03 §2.3: a cloud answer and a busy-lane overflow are always visible, never silent. */}
      {m.answeredBy?.kind === 'cloud' && !m.error && (
        <small data-testid="answered-by-cloud" title={t('chat.answeredBy.cloudTitle', { label: m.answeredBy.label })}
          className="flex w-fit max-w-full items-center gap-1 rounded-full bg-field px-2 py-0.5 text-xs text-fg-muted">
          <Cloud aria-hidden className="size-3 shrink-0" />
          <span className="truncate">{t('chat.answeredBy.cloud')} · {m.answeredBy.label}</span>
        </small>
      )}
      {m.overflow && !m.error && (
        <small data-testid="overflow-notice" className="text-xs text-fg-muted">{t('chat.overflow.busyUsing', { label: m.overflow.label })}</small>
      )}
      {(m.toolScope || m.skillScope) && !m.error && (() => {
        const ranTools = !!m.toolCalls?.some((c) => c.status !== 'denied' && c.status !== 'stopped');
        return (
          <small data-testid="tool-scope" title={t('chat.scope.title')} className="text-xs text-fg-subtle">
            {m.toolScope && t(ranTools ? 'chat.scope.using' : 'chat.scope.available', { tools: m.toolScope === 'all tools' ? t('chat.scope.allTools') : m.toolScopeBoxes?.length ? toolScopeText(sharedT, m.toolScopeBoxes) : m.toolScope })}
            {m.toolScope && m.skillScope && ' · '}
            {m.skillScope && t('chat.scope.skill', { name: m.skillScope })}
          </small>
        );
      })()}
      {!live && (() => {
        const fullInfo = replyFooterLine(m, {
          senderLabel: m.senderLabel ? senderLabelText(t, m.senderLabel) : '',
          contextLimit,
          account: !!account,
        });
        return (
          <div data-reply-actions="" className="flex min-w-0 items-center gap-1 opacity-0 transition-opacity duration-fast group-hover:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100 max-md:opacity-100">
            {answerCopy(m) && <CopyButton text={answerCopy(m)} />}
            {last && !m.error && !m.coworkTask && <Button variant="ghost" size="icon-sm" aria-label={t('chat.regenerate')} onClick={() => chat.regenerate(m.id)}><RotateCcw /></Button>}
            {prev && <Stepper kind="answer" index={prev.answer ?? 0} count={answers} onPick={(n) => chat.chooseAnswer(prev.id, n)} disabled={chat.streaming} />}
            {fullInfo && (
              <>
                {/* One line, cut where the column ends; pressing it shows all of it. */}
                <Popover>
                  <PopoverTrigger asChild>
                    <button type="button" data-reply-line title={fullInfo} className="ml-1 flex min-h-8 phone:min-h-touch min-w-0 items-center rounded-md px-1 text-left text-xs text-fg-subtle outline-none hover:text-fg-muted focus-visible:ring-2 focus-visible:ring-ring max-md:hidden">
                      <span data-testid="turn-engine-metrics" className="min-w-0 truncate max-md:hidden">{fullInfo}</span>
                    </button>
                  </PopoverTrigger>
                  <PopoverContent align="start" className="w-auto max-w-md px-3 py-2 text-xs text-fg-muted">{fullInfo}</PopoverContent>
                </Popover>
                <Popover>
                  <PopoverTrigger asChild>
                    <Button variant="ghost" size="icon-sm" className="md:hidden" aria-label={t('chat.replyInfo')}>
                      <Info />
                    </Button>
                  </PopoverTrigger>
                  <PopoverContent align="start" className="w-auto max-w-(--radix-popover-content-available-width) px-3 py-2 text-xs text-fg-muted"><span className="block max-w-xs">{fullInfo}</span></PopoverContent>
                </Popover>
              </>
            )}
          </div>
        );
      })()}
    </div>
  );
}

function UserMessage({ m, arrive, chat }: { m: Message; arrive?: boolean; chat: ChatApi }) {
  const t = useT();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(m.content);
  const versions = branchCount(m);
  if (editing) {
    return (
      <div className="ml-auto flex w-full max-w-4/5 flex-col gap-2 rounded-lg bg-elevated p-3">
        <Textarea value={draft} onChange={(e) => setDraft(e.target.value)} aria-label={t('chat.editMessage')} autoFocus rows={3}
          onKeyDown={(e) => { if (e.key === 'Escape') setEditing(false); if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); if (!draft.trim() || chat.streaming) return; setEditing(false); chat.editAndRerun(m.id, draft); } }} />
        <div className="flex justify-end gap-2">
          <Button size="sm" variant="ghost" onClick={() => { setEditing(false); setDraft(m.content); }}>{t('common.cancel')}</Button>
          <Button size="sm" variant="brand" disabled={!draft.trim() || chat.streaming} onClick={() => { setEditing(false); chat.editAndRerun(m.id, draft); }}>{t('chat.saveRerun')}</Button>
        </div>
      </div>
    );
  }
  return (
    <div className="group ml-auto flex max-w-4/5 min-w-0 flex-col items-end gap-1" data-role="user">
      <AttachmentChips names={m.files ?? []} label={t('chat.filesAttachedToMessage')} />
      <div dir="auto" data-arrive={arrive ? 'true' : undefined} className={arrive ? 'msg-u forced-outline whitespace-pre-wrap break-words nv-msg-in' : 'msg-u forced-outline whitespace-pre-wrap break-words'}>{m.content}</div>
      <div className="flex items-center gap-1 opacity-0 transition-opacity duration-fast group-hover:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100 max-md:opacity-100">
        <Stepper kind="version" index={m.branch ?? 0} count={versions} onPick={(n) => chat.chooseVersion(m.id, n)} disabled={chat.streaming} />
        <CopyButton text={m.content} />
        <Button variant="ghost" size="sm" aria-label={t('chat.editRerun')} title={t('chat.editRerun')} disabled={chat.streaming} onClick={() => { setDraft(m.content); setEditing(true); }}>
          <Pencil />
          <span className="hidden @md:inline">{t('chat.editRerun')}</span>
        </Button>
      </div>
    </div>
  );
}

/** What the rows of a chat read of it. `approvalsElsewhere` is only read for the newest reply, which is never held back. */
export const ROW_READS = ['chatId', 'streaming', 'genUi', 'decideTool', 'decideRouting', 'rerunTask', 'retry', 'continueReply', 'regenerate', 'chooseAnswer', 'chooseVersion', 'editAndRerun', 'answerUi'] as const satisfies readonly (keyof ChatApi)[];
type RowProps = Parameters<typeof AssistantMessage>[0];
/** A long chat draws only what changed: each word of an answer is one row, not three hundred. The newest reply is always drawn again. */
export function sameRow(a: Partial<RowProps>, b: Partial<RowProps>): boolean {
  if (a.last || b.last) return false;
  const names = new Set([...Object.keys(a), ...Object.keys(b)]) as Set<keyof RowProps>;
  for (const name of names) if (name !== 'chat' && !Object.is(a[name], b[name])) return false;
  return ROW_READS.every((name) => a.chat?.[name] === b.chat?.[name]);
}
const AssistantRow = memo(AssistantMessage, sameRow);
const UserRow = memo(UserMessage, sameRow);

/** The docked box grows (a long draft, attachments, the "engine is down" line). The page keeps its real height, so a starter reached with the keyboard scrolls clear of
 *  it, and the height of everything in it but the draft, so the draft can grow into what is left and no further.
 *  The browser scrolls a starter into view once, when it gets the focus. If there is less room a moment later, it is behind the box again: leaving the message box can bring
 *  the bottom bar back (use-keyboard-open.ts). So the starter that has the focus is brought back whenever the room changes. */
export function homeBoxHeight(box: HTMLDivElement | null) {
  if (!box || typeof ResizeObserver === 'undefined') return undefined;
  const room = box.closest('[data-home-docked]');
  const watch = new ResizeObserver(() => {
    const height = box.getBoundingClientRect().height;
    const draft = box.querySelector('textarea')?.getBoundingClientRect().height ?? 0;
    box.parentElement?.style.setProperty('--home-box-h', `${Math.ceil(height)}px`);
    box.parentElement?.style.setProperty('--home-box-rest', `${Math.ceil(height - draft)}px`);
    const focused = document.activeElement;
    if (focused?.closest('.suggest') && room?.contains(focused)) focused.scrollIntoView?.({ block: 'nearest' });
  });
  watch.observe(box);
  if (room) watch.observe(room);
  return () => watch.disconnect();
}

/**
 * The new-chat screen collapses while the message box has focus (#3565). A press on a button there blurred the box first, so the screen
 * jumped back before the tap ended and the click landed on empty space: Send did nothing the first time. A press on a button therefore
 * leaves focus in the box. Menus and sheets render outside this element and are left alone.
 */
function keepMessageFocus(e: MouseEvent<HTMLDivElement>) {
  const box = document.activeElement;
  if (box?.tagName !== 'TEXTAREA' || !e.currentTarget.contains(box)) return;
  const control = (e.target as Element).closest('button, a[href]');
  if (control && e.currentTarget.contains(control)) e.preventDefault();
}

/**
 * #4088: an assistant's conversation lives on the assistant's page, where a message goes to its runs with its instructions and tools. This
 * screen's composer would send without them, so an address naming such a chat goes there.
 */
export function ChatSurface() {
  const sub = useSubroute();
  const assistantId = sub.startsWith(ASSISTANT_CHAT_PREFIX) ? sub.slice(ASSISTANT_CHAT_PREFIX.length) : null;
  useEffect(() => { if (assistantId !== null) window.location.replace(`#/assistants/${encodeURIComponent(assistantId)}`); }, [assistantId]);
  return assistantId === null ? <ChatScreen /> : null;
}

/** The composer text of a chat that has no address yet. */
const NEW_CHAT_DRAFT = 'new-chat';

function ChatScreen() {
  const t = useT();
  const { layout } = useShell();
  const { user } = useSession();
  const { chats, projects, loaded, refresh } = useWorkspace();
  const sub = useSubroute();
  const freshChatNonce = useFreshChatNonce();
  const { freshId, start: startFresh } = useFreshChatId(user.id, sub, freshChatNonce);
  // A new session started from a chat that is too long to save more of keeps its project.
  const [fresh, setFresh] = useState<{ chatId: string; projectId: string | null } | null>(null);
  const chatId = sub || freshId;
  const freshHere = fresh && fresh.chatId === chatId ? fresh : null;
  // C23: a new chat that has no address yet keeps its half-typed message under one shared key.
  const draftKey = sub || NEW_CHAT_DRAFT;
  const row = chats.find((c) => c.id === chatId) ?? null;
  // A chat started from a project page is filed in that project from its first message. Looked up for the chat open now
  // (this surface stays mounted when another chat opens, so a value kept from the first render would belong to an earlier chat).
  const started = peekProjectChat(chatId);
  const chatHome = row ? row.projectId ?? null : started?.projectId ?? freshHere?.projectId ?? null;
  const project = projects.find((p) => p.id === row?.projectId) ?? null;
  // #223: the model chosen for this chat. A free chat holds one; so does a project chat the project is known for (not before the lists are read, and not a
  // chat started from a project page before its first message: it has no row, so no project here yet).
  const projectLocal = useProjectIsLocal(project);
  // The pick "New chat with Claude" takes into the new chat. In a project that chat has no row yet either, but its project is known to honour picks (the chat it came
  // from held this one): without it the first message would go to the project's model, not to the one the button named.
  const [carried, setCarried] = useState<{ chatId: string; choice: ChatModelChoice } | null>(null);
  const carriedHere = carried?.chatId === chatId;
  const modelChoice = useChatModelChoice(chatId, row, loaded && (chatHome === null || (!!project && projectLocal) || carriedHere), sub ? null : { key: draftKey, userId: user.id });
  const chat = useChat(chatId, row, !!sub && !started, chatHome, modelChoice.choice);
  const chatModelProp = modelChoice.enabled ? { choice: modelChoice.choice, onChoose: modelChoice.choose, onClear: modelChoice.clear } : undefined;
  // C17: chat organising (suggested project and tags) is the server's switch; off means no request of its own.
  const framing = useFeature('chatFraming').on;
  const frame = useChatFrame(framing);
  const sendRef = useRef(chat.send);
  sendRef.current = chat.send;
  const suggestRef = useRef(frame.suggest);
  suggestRef.current = frame.suggest;
  useEffect(() => { const s = takeProjectChat(chatId); if (s) { void suggestRef.current(chatId, s.text, s.projectId); void sendRef.current(s.text); } }, [chatId]);
  // Files attached to a message: into the open project, or (free chat) the chat's own storage. A chat started from a project page is already in it.
  const attachProject = project ?? projects.find((p) => p.id === (started?.projectId ?? freshHere?.projectId)) ?? null;
  const attachments = useChatAttachments(chatId, attachProject, refresh, undefined, { userId: user.id, unsent: !sub && !started && !freshHere?.projectId });
  const drop = useFileDrop((files) => void attachments.addFiles(files.map((f) => { const n = pastedName(f); return n === f.name ? f : new File([f], n, { type: f.type }); })), chat.streaming || attachments.busy);
  const { messages } = chat;
  const empty = messages.length === 0 && !chat.loading && !chat.historyFailed;
  const composerTextareaRef = useRef<HTMLTextAreaElement>(null);
  const focusComposer = useCallback(() => { composerTextareaRef.current?.focus(); }, []);
  const queueSendRef = useRef<(text: string, hooks?: QueueSendHooks) => boolean>(() => false);
  const steerQueueOn = useFeature('steerQueue').on;
  const lastReply = messages[messages.length - 1];
  const hasOpenUiCard = Boolean(chat.genUi && lastReply?.ui?.v === 1 && lastReply.ui.spec !== undefined && !lastReply.uiAnswered && !lastReply.uiClosed && specAsksQuestion(lastReply.ui.spec));
  const replyBroken = lastReply?.role !== 'assistant' || Boolean(lastReply.stopped || lastReply.error || lastReply.failure || lastReply.interrupted || lastReply.paused);
  const holdForQuestion = hasOpenUiCard && !chat.historyFailed && !chat.tooLong && !replyBroken;
  const canAutoDrain = !chat.historyFailed && !chat.tooLong && !replyBroken && !hasOpenUiCard;
  const steerTurnKey = `${chatId}:${messages.length}:${lastReply?.id ?? ''}`;
  const steerQueue = useSteerQueue({
    chatId,
    enabled: steerQueueOn && !empty && !chat.historyFailed && !chat.tooLong,
    streaming: chat.streaming,
    loading: chat.loading,
    canAutoDrain,
    holdAutoDrain: holdForQuestion,
    turnKey: steerTurnKey,
    onSendPrompt: useCallback((text: string, hooks?: QueueSendHooks) => queueSendRef.current(text, hooks), []),
    onStopForSteer: chat.stopForSteer,
  });
  const steerQueueActive = steerQueue.active;

  // Track messages that were already present when this chat finished loading, so history switches stay instant
  // while newly appended user/assistant turns animate in with .nv-msg-in (<= 240ms, transform + opacity only).
  // Kept strictly inside useLayoutEffect (no ref mutation during render) for React 19 StrictMode / concurrent safety
  // while avoiding a 1-frame flash before arrival motion attaches to newly appended turns.
  const arrivedTracker = useRef<{ chatId: string; seeded: boolean; seen: Set<string> }>({
    chatId: '',
    seeded: false,
    seen: new Set(),
  });
  const [arrivedIds, setArrivedIds] = useState<ReadonlySet<string>>(() => new Set());
  useLayoutEffect(() => {
    const tracker = arrivedTracker.current;
    if (tracker.chatId !== chatId) {
      tracker.chatId = chatId;
      tracker.seeded = false;
      tracker.seen = new Set();
      setArrivedIds((prev) => (prev.size === 0 ? prev : new Set()));
    }
    if (chat.loading) return;
    if (!tracker.seeded) {
      tracker.seeded = true;
      for (const m of messages) tracker.seen.add(m.id);
      return;
    }
    const added: string[] = [];
    for (const m of messages) {
      if (!tracker.seen.has(m.id)) {
        tracker.seen.add(m.id);
        added.push(m.id);
      }
    }
    if (added.length > 0) {
      setArrivedIds((prev) => {
        const next = new Set(prev);
        for (const id of added) next.add(id);
        return next;
      });
    }
  }, [chatId, chat.loading, messages]);

  // The chat's polite announcer: one line when a card arrives on this page's own stream (never on load, never the card's content).
  // The cards already in the chat when it opens are not new, so a remount or a return to the chat says nothing again.
  const [announcement, setAnnouncement] = useState('');
  const announced = useRef<{ chatId: string; ids: Set<string> } | null>(null);
  useEffect(() => {
    if (announced.current?.chatId !== chatId) {
      announced.current = { chatId, ids: new Set(messages.flatMap((m) => (m.ui ? [m.ui.uiId] : []))) };
      setAnnouncement('');
      return;
    }
    if (!chat.genUi) return;
    for (const m of messages) {
      if (m.role !== 'assistant' || !m.ui || announced.current.ids.has(m.ui.uiId)) continue;
      announced.current.ids.add(m.ui.uiId);
      const line = m.uiLive ? cardAnnouncement(t, m.ui.spec) : '';
      if (line) setAnnouncement(line === t('chat.genui.announce.question') && openApproval(m) ? `${line}. ${t('chat.genui.heldFirst')}` : line);
    }
  }, [chatId, messages, chat.genUi, t]);
  // C28: a skill pinned to the next message. Reset when the chat or its project changes, after a send, and when the skill is no longer offered.
  const [skillPin, setSkillPin] = useState('');
  const skillOptions = useSkillPinOptions(project?.id ?? null, `${project?.updatedAt ?? ''}:${chat.streaming}`, true);
  useEffect(() => { setSkillPin(''); }, [chatId, project?.id]);
  useEffect(() => { if (skillPin && !skillOptions.some((o) => o.value === skillPin)) setSkillPin(''); }, [skillOptions, skillPin]);
  // The project a new session started from the "too long" notice stays in.
  const sessionProjectId = row?.projectId ?? started?.projectId ?? freshHere?.projectId ?? null;
  const startNewSession = () => {
    const id = uid();
    setFresh({ chatId: id, projectId: sessionProjectId });
    startFresh(id);
    go('chat');
    return id;
  };
  // What the picked sign-in will read of this chat. "New chat" takes the pick and what is typed along; nothing is sent, and the text stays here too.
  const accountName = pickedAccount(modelChoice.choice, project);
  const earlier = useEarlier(chatId, accountName !== null, messages, chat.streaming);
  const newChatWithAccount = () => {
    const [typed, waiting] = [readDraft(draftKey), readDraft(NEW_CHAT_DRAFT)];
    // Something else may already wait unsent in the new chat's box: it is kept.
    if (typed.trim()) writeDraft(NEW_CHAT_DRAFT, waiting.trim() && waiting !== typed ? `${waiting}\n\n${typed}` : typed);
    const id = startNewSession();
    setCarried(modelChoice.choice ? { chatId: id, choice: modelChoice.choice } : null);
  };
  const applied = useRef<string | null>(null);
  useEffect(() => {
    if (!modelChoice.enabled || !carried || !carriedHere || applied.current === chatId) return;
    applied.current = chatId;
    modelChoice.choose(carried.choice);
  }, [chatId, carried, carriedHere, modelChoice]);
  const context = useContextMeter(chatId, project?.id ?? null, messages, chat.streaming, answersElsewhere(messages, modelChoice.choice, project));
  // "Shorten it" is offered only where it can help: a chat long enough to have something to shorten, a message without a pinned skill (the
  // server refuses those), and once. It shortens, then sends the same message again.
  const shortenTried = useRef(new Set<string>());
  const shortenFor = (ask: Message | undefined, reply: Message) => {
    if (ask?.role !== 'user' || ask.skill || !context.compactable || chat.tooLong || chat.saveError || (shortenTried.current.has(ask.content) && !context.busy)) return undefined;
    return { busy: context.busy, run: () => { shortenTried.current.add(ask.content); void context.compact().then((done) => { if (done) chat.retry(reply.id); }); } };
  };

  const viewport = useRef<HTMLDivElement>(null);
  const [atEnd, setAtEnd] = useState(true);
  const stick = useRef(true);
  // #177 (noevia#2906): the reader's wheel or key said "up" and the scroll that follows has not finished, or has not started.
  // While set, no streamed chunk or resize pins the view to the end, and the position alone does not re-arm following.
  const away = useRef(false);
  const lastTop = useRef(0);
  /** The questions it has met at their beginning. */
  const met = useRef(new Set<string>());
  const lastHeight = useRef(0);
  const pin = () => {
    const el = viewport.current;
    if (!el || !stick.current || away.current) return;
    if (askAtStart(el, met.current)) { stick.current = false; lastTop.current = el.scrollTop; lastHeight.current = el.clientHeight; setAtEnd(false); return; }
    el.scrollTop = el.scrollHeight;
    lastTop.current = el.scrollTop;
    lastHeight.current = el.clientHeight;
  };
  const foot = useRunFoot(pin);
  const leaveEnd = () => { away.current = true; stick.current = false; setAtEnd(false); };
  const onScroll = () => {
    const el = viewport.current;
    if (!el) return;
    // While the page follows the talk it scrolls by itself, and a question is new until it was met at its beginning.
    if (!stick.current) metByHim(el, met.current);
    const previousTop = lastTop.current;
    // The page got another height (the memory line above the box comes late when a chat opens) before the event of our own jump to the end came: the end is elsewhere now, and
    // the browser may have cut the place by a few pixels in between. He hasn't moved: a finger, the wheel or a key would have said so. So it goes on to the end.
    if (stick.current && !away.current && el.clientHeight !== lastHeight.current && Math.abs(el.scrollTop - previousTop) < END_THRESHOLD) pin();
    lastHeight.current = el.clientHeight;
    lastTop.current = el.scrollTop;
    const out = reconcileScroll(away.current, previousTop, el);
    away.current = out.away;
    if (out.end === null) return;
    stick.current = out.end;
    setAtEnd(out.end);
  };
  const onWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    const el = viewport.current;
    if (!el || e.defaultPrevented) return;
    if (wheelLeavesEnd(e.deltaY, el, e.target, e.ctrlKey)) leaveEnd();
    else if (e.deltaY > 0 && !e.ctrlKey) away.current = false;
  };
  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const el = viewport.current;
    if (el && !e.defaultPrevented && keyLeavesEnd(e, el)) leaveEnd();
  };
  // A finger has no wheel event: a slow drag that pulls the content up leaves the end the same way. Where the finger started.
  const touchY = useRef<number | null>(null);
  const onTouchStart = (e: React.TouchEvent<HTMLDivElement>) => { touchY.current = e.touches.length === 1 ? e.touches[0].clientY : null; };
  const onTouchMove = (e: React.TouchEvent<HTMLDivElement>) => {
    const el = viewport.current;
    const startY = touchY.current;
    if (!el || startY === null || e.defaultPrevented || e.touches.length !== 1) return;
    const y = e.touches[0].clientY;
    if (touchLeavesEnd(startY, y, el, e.target)) { leaveEnd(); touchY.current = y; }
    else if (y - startY < -TOUCH_SLOP) away.current = false; // dragging the content down, back toward the end
  };
  const onTouchEnd = () => { touchY.current = null; };
  const jump = () => { away.current = false; if (viewport.current) metByHim(viewport.current, met.current, true); viewport.current?.scrollTo({ top: viewport.current.scrollHeight, behavior: 'smooth' }); stick.current = true; };
  useEffect(() => { stick.current = true; away.current = false; setAtEnd(true); }, [chatId]);
  useEffect(() => { pin(); }, [messages]);
  // Something in the transcript grows after it was drawn (a task card loading its status, an image): stay at the end if the reader was there.
  useEffect(() => {
    const el = viewport.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const watch = new ResizeObserver(() => { pin(); });
    for (const child of Array.from(el.children)) watch.observe(child);
    // The page itself gets shorter when the box below grows or a phone's keyboard opens (an iPhone sends no window resize then). A new chat has no end to stay at.
    if (messages.length > 0) watch.observe(el);
    return () => watch.disconnect();
  }, [messages.length === 0, chat.loading]);
  // A rotation or window resize rewraps the text: stay at the end if the reader was there.
  useEffect(() => {
    const onResize = () => { pin(); };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  const send = (text: string, turn?: { files: string[]; turnImageIds: string[] }, hooks?: QueueSendHooks) => {
    // A manual send during a post-stop busy wait pauses the waiting item first so queue order stays intact.
    if (!hooks && steerQueueActive && steerQueue.busyWaiting) steerQueue.pauseDrain();
    // A new chat gets its address now, without a remount, so its reply keeps streaming.
    if (!sub) window.history.replaceState(window.history.state, '', `#/chat/${chatId}`);
    stick.current = true;
    away.current = false;
    // C17: a new chat's first message also asks for a suggested project and tags; it never delays the reply.
    if (messages.length === 0) void frame.suggest(chatId, text, project?.id ?? started?.projectId ?? null);
    void chat.send(text, undefined, { ...turn, ...(skillPin ? { skill: skillPin as SkillPin } : {}), ...(hooks ?? {}) });
    setSkillPin('');
  };
  // The queue's own sends go through send() too, and are told whether a turn actually began (so nothing leaves the queue unsent).
  queueSendRef.current = (text: string, hooks?: QueueSendHooks) => {
    if (isChatStreaming(chatId) || chat.historyFailed || chat.tooLong) return false;
    send(text, undefined, hooks);
    return isChatStreaming(chatId);
  };

  // C31: a server with no model installed says why a first reply cannot start, once and plainly (a failed read says nothing).
  const [noModel, setNoModel] = useState(false);
  const [awake, setAwake] = useState<boolean | null>(null);
  const [modelsRev, setModelsRev] = useState(0);
  useModelsChanged(useCallback(() => setModelsRev((n) => n + 1), []));
  const hello = greeting(t, user.displayName || user.username, chats.some((c) => c.id !== chatId) || (loaded ? false : null), awake);
  useEffect(() => {
    if (!empty) return;
    let live = true;
    fetchInstalledModels().then((rows) => { if (!live) return; setNoModel(Array.isArray(rows) && rows.length === 0); setAwake(rows.some((m) => isResident(m) && m.chatCapable !== false && !isSystemModel(m.name))); }).catch(() => { if (live) { setNoModel(false); setAwake(false); } });
    return () => { live = false; };
  }, [empty, modelsRev]);
  // A8: in-chat unreachable-model banner backed by GET /api/health (which probes only the env-default local provider).
  // Shown only when this chat's selected model is served by the default local provider, not a cloud or other registered provider.
  const projectUsesDefaultProvider = useProjectUsesDefaultProvider(attachProject);
  const effectiveChatModel = modelChoice.choice ?? (row?.source && row.source !== 'local' && row.model ? { routing: 'manual' as const, source: row.source, model: row.model } : row?.routing === 'manual' && row.model ? { routing: 'manual' as const, model: row.model } : null);
  const selectedCloudModel = effectiveChatModel?.routing === 'manual' && (isCloudModel(effectiveChatModel.model) || isExternalSource(effectiveChatModel.source));
  const awaitingChatContext = (!!sub && !loaded) || (chatHome !== null && !attachProject);
  const usesDefaultLocalProvider = !awaitingChatContext && !selectedCloudModel && projectUsesDefaultProvider;
  const [inferenceDown, setInferenceDown] = useState(false);
  const [checkingHealth, setCheckingHealth] = useState(false);
  const healthMounted = useRef(true);
  const healthSeq = useRef(0);
  const healthInFlight = useRef(false);
  useEffect(() => { healthMounted.current = true; return () => { healthMounted.current = false; }; }, []);
  const checkHealth = useCallback(() => {
    if (healthInFlight.current) return;
    healthInFlight.current = true;
    const seq = ++healthSeq.current;
    setCheckingHealth(true);
    fetchHealth()
      .then((h) => { if (healthMounted.current && seq === healthSeq.current) setInferenceDown(h?.inferenceUp === false); })
      .catch(() => { /* quiet on network error or older server */ })
      .finally(() => {
        if (seq === healthSeq.current) {
          healthInFlight.current = false;
          if (healthMounted.current) setCheckingHealth(false);
        }
      });
  }, []);
  useEffect(() => { if (usesDefaultLocalProvider) checkHealth(); }, [usesDefaultLocalProvider, checkHealth]);
  useEffect(() => {
    if (!usesDefaultLocalProvider || !inferenceDown) return;
    const onFocus = () => checkHealth();
    window.addEventListener('focus', onFocus);
    // The notice clears by itself once the model is back, also in a tab that stays in view (no focus event then).
    const timer = window.setInterval(checkHealth, 15_000);
    return () => { window.removeEventListener('focus', onFocus); window.clearInterval(timer); };
  }, [usesDefaultLocalProvider, inferenceDown, checkHealth]);
  const healthBanner = usesDefaultLocalProvider && inferenceDown ? (
    <div role="status" data-chat-health-banner="down" className="flex w-full flex-wrap items-center justify-between gap-2 rounded-lg bg-warn/10 px-3 py-2 text-sm text-fg">
      <span>{t('chat.modelUnreachable')}</span>
      <span className="flex items-center gap-2">
        {user.role === 'admin' && (
          <Button variant="ghost" size="sm" className="phone:min-h-touch" onClick={() => go('engine')}>{t('chat.openEngineToCheck')}</Button>
        )}
        <Button variant="secondary" size="sm" className="phone:min-h-touch" disabled={checkingHealth} onClick={checkHealth}>{t('chat.retryHealth')}</Button>
      </span>
    </div>
  ) : null;
  const missing = !!sub && loaded && !row && !chat.loading && messages.length === 0;
  const transcript = () => transcriptCopy(t, messages);
  // Pin, rename, export and move live in the chat's rail menu; the header keeps only Copy chat.
  const chatActions = messages.length === 0 ? null : <>{framing && row && <ChatLinks chat={row} chats={chats} onOpen={(id) => go('chat', id)} />}<CopyButton text={transcript} label={t('chat.copyChat')} /></>;
  const title = row?.title || (empty ? t('chat.title.new') : messages.find((m) => m.role === 'user')?.content.slice(0, 60) || t('chat.title.fallback'));

  return (
    <SurfaceLayout title={title} actions={chatActions} compose={empty ? undefined : () => go('chat')} bare runs>
      <div className="relative flex min-h-0 flex-1 flex-col" data-drop={drop.over || undefined} {...(missing ? {} : drop.dropProps)}>
      {missing ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 text-sm text-fg-muted">
          <p>{t('chat.missing')}</p>
          <Button variant="secondary" onClick={() => go('chat')}>{t('chat.startNew')}</Button>
        </div>
      ) : empty ? (
        // One box, one place in the page, on every width: turning a phone keeps its focus, its caret and an open sheet. The styles dock it at the bottom
        // (prototype.css, data-home-docked), where it stays from the first frame through typing and sending.
        <div className="run-scroll min-h-0 flex-1 overflow-y-auto overscroll-contain" data-home-docked="" onMouseDown={keepMessageFocus}>
          <div className="chat-home">
            <div className="chat-home-body">
              <Greet className="greet">
                <NoeviaMark className="logo" />
                <h1 className="display">{hello.hello}</h1>
                {hello.more && <p data-greet-more="" className="greet-more">{hello.more}</p>}
              </Greet>
              {noModel && (
                <p role="status" className="-mt-2 text-center text-sm text-fg-muted">
                  {t('chat.noModel')}{' '}
                  {user.role === 'admin'
                    ? <button type="button" className="underline underline-offset-2 hover:text-fg" onClick={() => go('engine')}>{t('chat.openEngineToAdd')}</button>
                    : t('chat.askAdminToAdd')}
                </p>
              )}
              <div ref={homeBoxHeight} className="home-box">
                {healthBanner && <div className="mb-2">{healthBanner}</div>}
                <Composer placeholder={t('chat.homePlaceholder')} onSend={send} project={project} chatModel={chatModelProp} attachments={attachments} draftKey={draftKey} toolsChat={{ chatId, home: chatHome }} skillPin={{ options: skillOptions, value: skillPin, onChange: setSkillPin }} />
              </div>
              {layout.suggestions === 'show' && <ul aria-label={t('chat.suggestions')} className="suggest">
                {STARTERS.map((g) => {
                  const Icon = SUGGESTION_ICON[g.icon];
                  const text = t(g.text);
                  return (
                    <li key={g.id}>
                      <button
                        type="button"
                        onClick={() => send(text)}
                      >
                        <Icon className="i" strokeWidth={1.6} />
                        <span className="grow">{text}</span>
                      </button>
                    </li>
                  );
                })}
              </ul>}
            </div>
          </div>
        </div>
      ) : (
        <>
          <div className="relative flex min-h-0 flex-1 flex-col">
            <h1 className="sr-only">{title}</h1>
            <p role="status" aria-live="polite" data-chat-announcer className="sr-only">{announcement}</p>
            <ScrollArea className="run-talk flex-1" viewportRef={viewport} onViewportScroll={onScroll} onViewportWheel={onWheel} onViewportKeyDown={onKeyDown} onViewportTouchStart={onTouchStart} onViewportTouchMove={onTouchMove} onViewportTouchEnd={onTouchEnd}>
              <div className="thread">
                {chat.loading && (
                  <div role="status" data-chat-loading className="flex flex-col gap-5 py-1">
                    <span className="sr-only">{t('chat.loadingChat')}</span>
                    <div className="flex justify-end"><div className="nv-shimmer h-10 w-52 max-w-3/4 rounded-xl" /></div>
                    <div className="flex flex-col gap-2.5">
                      <div className="nv-shimmer h-4 w-4/5 rounded-sm" />
                      <div className="nv-shimmer h-4 w-3/5 rounded-sm" />
                      <div className="nv-shimmer h-4 w-2/5 rounded-sm" />
                    </div>
                  </div>
                )}
                {/* noevia#4499: the oldest messages of a very long chat are kept in an archive file, not shown here. */}
                {chat.archived > 0 && !chat.loading && messages.length > 0 && (
                  <p role="note" data-chat-archived className="flex items-center gap-3 text-center text-xs text-fg-muted before:h-px before:min-w-4 before:flex-1 before:bg-fg/20 after:h-px after:min-w-4 after:flex-1 after:bg-fg/20">
                    {t.plural('chat.archived', chat.archived, { count: formatCount(chat.archived) })}
                  </p>
                )}
                {(() => {
                  // C17: the filing suggestion was made from the first message. It stands after the first answer, once that is there, so nothing comes between the
                  // two, and does not move down with every new turn. An answer stopped with no text gets none.
                  const firstUserIndex = messages.findIndex((x) => x.role === 'user');
                  const firstReply = messages[firstUserIndex + 1];
                  const firstReplyEmptyStop = !!firstReply && firstReply.role === 'assistant' && !!firstReply.stopped && !firstReply.content;
                  const firstDiary = messages.findIndex(usedDiary);
                  const turns = messages.map((m, i) => m.role === 'user' ? (
                    <div key={m.id} className="@container flex min-w-0 flex-col gap-3">
                      <UserRow m={m} arrive={arrivedIds.has(m.id)} chat={chat} />
                    </div>
                  ) : (
                    <AssistantRow key={m.id} m={m} firstMessage={i === firstUserIndex + 1} shorten={i === messages.length - 1 ? shortenFor(messages[i - 1], m) : undefined} diaryBefore={firstDiary >= 0 && firstDiary < i} arrive={arrivedIds.has(m.id)} prev={messages[i - 1]?.role === 'user' ? messages[i - 1] : undefined} last={i === messages.length - 1} chat={chat} project={project} resetModel={modelChoice.enabled && modelChoice.choice ? modelChoice.clear : undefined} contextLimit={context.view?.meter.limit ?? null} />
                  ));
                  const answered = firstReply?.role === 'assistant' && !firstReplyEmptyStop && !(chat.streaming && messages.length === firstUserIndex + 2);
                  if (answered && framing && frame.drafts[chatId]) turns.splice(firstUserIndex + 2, 0, (
                    <FrameChips key="filing" draft={frame.drafts[chatId]} projects={chatDestinations(projects).map((p) => ({ id: p.id, name: p.name }))}
                      onAction={(a) => frame.act(chatId, a)} onAccept={(tagText) => { const d = frame.drafts[chatId]; if (d) void frame.accept(chatId, d, tagText); }} />
                  ));
                  return turns;
                })()}
                <WaitingApproval chat={chat} />
              </div>
            </ScrollArea>
            {!atEnd && (
              <div className="chat-jump pointer-events-none absolute inset-0">
                <div className="pointer-events-none absolute inset-x-0 bottom-3 flex justify-center px-4 max-md:justify-end">
                  <Button variant="secondary" size="sm" aria-label={t('chat.jumpToLatest')} className="pointer-events-auto rounded-full shadow-raised max-md:size-11 max-md:p-0" onClick={jump}><ArrowDown /><span className="max-md:sr-only">{t('chat.jumpToLatest')}</span></Button>
                </div>
              </div>
            )}
          </div>
          <div ref={foot} className="run-foot">
          {chat.tooLong ? (
            // #311: the server will not save more of this chat. Not an error: the chat is kept; the next message goes to a new chat (same project).
            <div role="status" className="flex flex-wrap items-center justify-center gap-x-3 gap-y-2 px-4 pb-2 text-center text-sm text-fg-muted">
              <p>{t('chat.tooLong')}</p>
              <Button size="sm" variant="secondary" onClick={() => startNewSession()}>{t('chat.startNew')}</Button>
            </div>
          ) : chat.saveError && <p role="status" className="px-4 pb-1 text-center text-xs text-danger">{chat.saveError}</p>}
          <div className="dock print:hidden">
            {/* A chat whose history did not load, or that is too long to save more of, cannot take a message: inert, so nothing typed here is sent and lost. The line above says why. */}
            {healthBanner && <div className="mb-2">{healthBanner}</div>}
            {earlier && accountName && <AccountEarlier earlier={earlier} name={accountName} onNewChat={newChatWithAccount} />}
            <div inert={chat.historyFailed || chat.tooLong} className={chat.historyFailed || chat.tooLong ? 'opacity-50' : undefined}>
              <ContextMeter state={context} /><Composer onSend={send} streaming={chat.streaming} onStop={chat.stop} textareaRef={composerTextareaRef} onBeforeStop={steerQueueActive ? steerQueue.pauseDrain : undefined} onQueue={steerQueueActive ? steerQueue.enqueue : undefined} onSteer={steerQueueActive ? steerQueue.steer : undefined} steerQueueBusy={steerQueueActive ? steerQueue.busy : false} aboveBox={steerQueueActive ? <QueueStrip enabled={steerQueueActive} chatKey={chatId} items={steerQueue.items} paused={steerQueue.paused} busyWaiting={steerQueue.busyWaiting} streaming={chat.streaming} busy={steerQueue.busy} status={steerQueue.status} error={steerQueue.error} onEditingChange={steerQueue.setEditing} onFocusComposer={focusComposer} onStopWaiting={steerQueue.pauseDrain} onEdit={steerQueue.editItem} onMove={steerQueue.moveItem} onPromote={steerQueue.promoteItem} onRemove={steerQueue.removeItem} onClear={steerQueue.clearAll} onDrainNext={steerQueue.drainNext} /> : undefined} busy={context.busy} project={project} chatModel={chatModelProp} attachments={attachments} draftKey={draftKey} toolsChat={{ chatId, home: chatHome }} skillPin={{ options: skillOptions, value: skillPin, onChange: setSkillPin }} />
            </div>
          </div>
          </div>
        </>
      )}
      {drop.over && (
        <div aria-hidden className="pointer-events-none absolute inset-2 flex items-center justify-center rounded-xl bg-surface/90 text-sm text-fg ring-2 ring-brand">
          {t('chat.dropFiles')}
        </div>
      )}
      </div>
    </SurfaceLayout>
  );
}
