// The live line's steps (A53): what a reply is doing, as short steps, from the events its stream really carries. Pure, so it is unit-tested.
// The kinds, their names and the Diary rule are shared with Novie's own steps, whose events `readStep` reads.
//
// What a step may show is decided here, not where it is drawn. `hideForDiary` is the last thing every list goes through: an answer that used the
// Diary keeps only the kinds of its steps, also of the ones before the Diary: no words, no times, nothing to open. Keys and folders in a command
// are hidden by `plainCommand`. The folded line, the list and what a screen reader hears all read the same `detail`.
import type { StepMark, ToolCallView } from '../../shared/types';

export const STEP_KINDS = [
  'thinking', 'planning', 'diary', 'memory', 'reading', 'looking', 'searching', 'browsing', 'writing', 'drawing', 'terminal', 'screen',
  'helping', 'asking', 'shortening', 'tool',
] as const;
export type StepKind = (typeof STEP_KINDS)[number];

/** 'unfinished': stopped, or never run. */
export type StepEnd = 'failed' | 'declined' | 'unfinished';
/** Now: 'reading', 'writing', 'using' (which of the two is not known), 'asking' (it waits for a yes). After: 'read' and 'wrote' only when the call
 *  says so, 'used' when nothing is known, else how it ended. */
export type DiaryWord = 'reading' | 'writing' | 'using' | 'asking' | 'read' | 'wrote' | 'used' | 'declined' | 'unfinished';

export interface LiveStep {
  id: string;
  /** 'other': a kind this page does not know yet; it is shown by its `title`. */
  kind: StepKind | 'other';
  title?: string;
  /** One line of plain foreign text, or null. Never set on a Diary step. */
  detail: string | null;
  state: 'open' | 'done' | 'failed' | 'stopped';
  /** How a step ended that did not do what its name says. Only a code: it stays when the words of a Diary answer go. */
  ended?: StepEnd;
  /** What a Diary step may be called, from its call's own state. Never a word from the Diary. */
  diary?: DiaryWord;
  since: number | null;
  until: number | null;
  /** The reply's tool call this step is, for its row in the opened list. */
  call?: ToolCallView;
  /** The part of the reply's thinking this step is, for its row in the opened list. */
  thought?: string;
}

// ── Plain words ──

const DETAIL_MAX = 60;
const THOUGHT_MAX = 120;

/** What looks like a key whatever stands around it: a long run of letters and digits mixed, or a sign-in inside an address. */
const KEY = /(?=[A-Za-z0-9+/_=]*\d)(?=[A-Za-z0-9+/_=]*[A-Za-z])[A-Za-z0-9+_=]{28,}|:\/\/[^/\s]+@|-----BEGIN|\b(?:sk|pk|gh[opsu]|xox[abp]|nv[as])[-_][A-Za-z0-9_-]{8,}/;
/** Words that stand beside one, in the app's languages. */
const KEY_WORD = /pass(?:wd|word|phrase)?\b|passwor[dt]|passord|kennwort|zugangsdaten|contraseña|mot de passe|\bsenha\b|parola d['’]ordine|wachtwoord|lösenord|secret|token|api[-_]?key|private[-_]?key|credential|authori[sz]ation|bearer|cookie/i;

/** The one question for every kind of detail: may a password or key be in it? */
const maySecret = (text: string): boolean => KEY_WORD.test(text) || KEY.test(text);

/** A command as a step may show it: null when it may hold a password or key (cutting pieces out would leave something behind sooner or
 *  later), and every folder shortened to the last name of its path. */
export function plainCommand(command: string): string | null {
  if (maySecret(command)) return null;
  return oneLine(command.replace(/(^|[\s"'=(:])(?:~|\.{1,2}|[A-Za-z]:)?(?:[\\/][^\s"'\\/]+)*[\\/]([^\s"'\\/]*)/g, (_all, before: string, last: string) => `${before}${last || '…'}`));
}

/** One line of plain text: no control, invisible or direction characters, cut between words. */
export function oneLine(value: unknown, max = DETAIL_MAX): string | null {
  if (typeof value !== 'string') return null;
  if (maySecret(value)) return null;
  const text = value.slice(0, 4000).replace(/\p{Cf}/gu, '').replace(/[\p{Cc}\s]+/gu, ' ').trim();
  if (!text) return null;
  const letters = [...text];
  if (letters.length <= max) return text;
  const cut = letters.slice(0, max - 1).join('');
  const space = cut.lastIndexOf(' ');
  return `${(space > max / 2 ? cut.slice(0, space) : cut).replace(/[\s.,;:]+$/, '')}…`;
}

const LEAD_IN = /^(?:(?:okay|ok|alright|all right|right|so|well|now|hmm+|wait|actually|also|gut|also gut|na gut)\b[\s,.:;!…-]*)+/i;
/** Sentences that only say that thinking goes on. */
const FILLER = [
  /^(?:the |this )?(?:user|person|human)(?:'s|’s)?\b/i,
  /^(?:they|he|she) (?:want|wants|ask|asks|asked|need|needs|would like|are asking|is asking)\b/i,
  /^(?:let me|let's|let’s|let us|i(?:'ll|’ll| will| need to| should| have to| must| can| want to)|we (?:need to|should|can)) (?:think|see|start|begin|consider|figure|respond|answer|reply|look|check|proceed|continue|be careful|make sure)\b.{0,30}$/i,
  /^(?:der |die )?(?:nutzer|nutzerin|benutzer|benutzerin|person)\b/i,
  /^(?:ich (?:muss|sollte|werde|will)|lass mich|wir (?:müssen|sollten)) .{0,20}(?:nachdenken|überlegen|antworten|schauen|sehen|prüfen)\b/i,
];

/** The latest full sentence of the thinking so far that says something; when the step is over, its last words count too. Else null, and the
 *  line says only "Thinking". */
export function latestThought(text: string, over: boolean): string | null {
  const tail = text.slice(-600);
  const parts = tail.split(/(?<=[.!?…])\s+|\n+/);
  if (!over && !/(?:[.!?…]\s+|\n)$/.test(tail)) parts.pop();
  if (text.length > tail.length && parts.length > 1) parts.shift();
  for (const part of parts.reverse()) {
    const plain = part.replace(/^[\s>#]*(?:[-*+]\s+|\d+[.)]\s+)?/, '').replace(/\*\*|__|`/g, '');
    const says = plain.replace(LEAD_IN, '');
    if (says.split(/\s+/).filter((w) => /\p{L}{2}/u.test(w)).length < 3 || FILLER.some((f) => f.test(says))) continue;
    return oneLine(says, THOUGHT_MAX);
  }
  return null;
}

// ── Which kind a tool is ──

/** The name as the server compares it for the Diary: invisible characters gone, full-width letters folded, lower case. */
const plainName = (name: string) => name.normalize('NFKC').replace(/[\p{Cf}\p{Cc}\p{Default_Ignorable_Code_Point}\s]/gu, '').toLowerCase();

/** Wider than the server's own rule on purpose: any name with diary or journal in it. */
export const isDiaryTool = (name: string): boolean => /diary|journal/.test(plainName(name));

const DIARY_WRITES = /(?:^|_)(?:write|append|add|create|edit|update|save|delete|remove|replace|move)(?:_|$)/;
const DIARY_READS = /(?:^|_)(?:read|search|list|find|get|look|open)(?:_|$)/;

/** What a call to the Diary did. A write counts as one only once the server said it was applied; a name that tells neither is just "used". */
export function diaryWord(call: Pick<ToolCallView, 'name' | 'status' | 'applied'>, live: boolean, end: StepEnd | undefined): DiaryWord {
  const n = plainName(call.name).replace(/-/g, '_');
  const does = DIARY_WRITES.test(n) ? 'write' : DIARY_READS.test(n) ? 'read' : null;
  if (live && call.status === 'pending') return 'asking';
  if (live && call.status === 'running') return does === 'write' ? 'writing' : does === 'read' ? 'reading' : 'using';
  if (end) return end === 'declined' ? 'declined' : 'unfinished';
  if (call.status !== 'done') return 'used';
  return does === 'read' ? 'read' : does === 'write' && call.applied ? 'wrote' : 'used';
}

/** One word for a whole answer: what all its Diary steps have in common; else that it was used, if any of them did something. */
export function diarySum(steps: readonly LiveStep[]): DiaryWord {
  const words = new Set(steps.flatMap((s) => (s.kind === 'diary' ? [s.diary ?? 'used'] : [])));
  const [only] = words;
  if (words.size === 1) return only!;
  return [...words].some((w) => w !== 'declined' && w !== 'unfinished' && w !== 'asking') ? 'used' : 'unfinished';
}

/** "mcp__github__search_issues" -> "search_issues": what is left for a person to read. */
export const bareToolName = (name: string): string => name.split('__').filter(Boolean).pop() ?? name;

const FILE_WRITES = /^(?:write|create|edit|append|replace|patch|update|save)_(?:file|text|page|note|document)|_(?:write|create|append|update|edit)_(?:file|note|content|page)$|replace_text$|^(?:apply_)?patch$|page_save$|^str_replace/;

export function toolKind(name: string): StepKind {
  if (isDiaryTool(name)) return 'diary';
  const n = plainName(bareToolName(name)).replace(/-/g, '_');
  if (/^(?:execute_command|run_command|execute_code|terminal|shell|bash)$/.test(n)) return 'terminal';
  if (/^(?:todo|todo_write|todo_read|plan|planning|update_plan)$/.test(n)) return 'planning';
  if (/^(?:computer|computer_use)$/.test(n)) return 'screen';
  if (/^(?:delegate_task|delegate|subagent|spawn_agent)$/.test(n)) return 'helping';
  if (/(?:^|_)(?:memory|memories|remember|recall)(?:_|$)/.test(n)) return 'memory';
  if (/^(?:tavily_)?(?:extract|crawl|map)$|^web_(?:extract|fetch|read)$|^(?:fetch|open|read|browse)_(?:url|web|webpage|page_url)$|^browser(?:_|$)|^web_browse/.test(n)) return 'browsing';
  if (/(?:^|_)search(?:_|$)|_find_(?:files|by_name|by_type)$|(?:^|_)research$/.test(n)) return 'searching';
  if (/^(?:generate|create|draw|paint|edit)_(?:image|picture|drawing)$|^(?:paint|inkscape|draw|render_ui)$/.test(n)) return 'drawing';
  if (/^(?:vision|look|describe_image|analy[sz]e_image|view_image)$/.test(n)) return 'looking';
  if (FILE_WRITES.test(n)) return 'writing';
  if (/(?:^|_)read_(?:file|repository|project_file|note|page|document)$|^wikipedia_read$/.test(n)) return 'reading';
  return 'tool';
}

function argsOf(raw: string): Record<string, unknown> {
  try {
    const v: unknown = JSON.parse(raw);
    return v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : {};
  } catch { return {}; }
}
const firstText = (args: Record<string, unknown>, keys: readonly string[]): string | undefined => {
  for (const k of keys) { const v = args[k]; if (typeof v === 'string' && v.trim()) return v; }
  return undefined;
};
/** The last part of a path; an address or an id is no file name. */
const fileName = (path: string | undefined): string | null => {
  const last = path?.split(/[\\/]/).filter((p) => p.trim()).pop();
  return last ? oneLine(last) : null;
};
const siteName = (url: string | undefined): string | null => {
  try { const u = new URL(url ?? ''); return /^https?:$/.test(u.protocol) ? oneLine(u.hostname.replace(/^www\./, '')) : null; } catch { return null; }
};
/** The few words of a tool step, only from its own event. `label` is the tool's plain name, as its row in the chat has always shown it. */
export function toolDetail(kind: StepKind, call: ToolCallView, label: (name: string) => string): string | null {
  const args = argsOf(call.args);
  switch (kind) {
    case 'searching': return oneLine(firstText(args, ['query', 'q', 'search', 'keyword', 'keywords', 'pattern', 'term', 'input']));
    case 'browsing': return siteName(firstText(args, ['url', 'href', 'link']) ?? (Array.isArray(args.urls) && typeof args.urls[0] === 'string' ? args.urls[0] : undefined));
    case 'reading': case 'writing': {
      const path = firstText(args, ['path', 'file_path', 'filename', 'file', 'name', 'title']);
      // A drive target is the file's name with its id, so only the name in the call is used for one.
      return fileName(path ?? (call.targetKind ? undefined : call.target));
    }
    case 'terminal': {
      const command = firstText(args, ['command', 'cmd', 'code']);
      return command ? plainCommand(command) : null;
    }
    case 'planning': {
      const items = Array.isArray(args.todos) ? args.todos : Array.isArray(args.plan) ? args.plan : [];
      const now = items.find((i): i is Record<string, unknown> => !!i && typeof i === 'object' && (i as { status?: unknown }).status === 'in_progress');
      return now ? oneLine(firstText(now, ['content', 'step', 'title'])) : null;
    }
    case 'tool': return oneLine(label(bareToolName(call.name)));
    default: return null;
  }
}

// ── The Diary rule ──

/** How much of the thinking may be seen: 'all'; 'word', only that there is some, with the text behind its own tap (the answer may use the
 *  Diary); 'none', not even that (the chat has used the Diary). */
export type Thoughts = 'all' | 'word' | 'none';

/** The last word on what a list of steps may show. */
export function hideForDiary(steps: LiveStep[], thoughts: Thoughts = 'all'): LiveStep[] {
  if (steps.some((s) => s.kind === 'diary')) return steps.map((s) => ({ id: s.id, kind: s.kind === 'other' ? 'tool' : s.kind, detail: null, state: s.state === 'open' ? 'open' : 'done', ...(s.ended ? { ended: s.ended } : {}), ...(s.kind === 'diary' ? { diary: s.diary ?? 'used' } : {}), since: null, until: null }));
  if (thoughts === 'all') return steps;
  return steps.map((s) => {
    if (s.kind !== 'thinking') return s;
    const { thought, ...rest } = s;
    return { ...rest, detail: null, ...(thoughts === 'word' && thought !== undefined ? { thought } : {}) };
  });
}

/** An answer that used the Diary has no number of steps and no time either. */
export const isDiaryAnswer = (steps: readonly LiveStep[]): boolean => steps.some((s) => s.kind === 'diary');

type DiaryTrace = { toolCalls?: readonly Pick<ToolCallView, 'name'>[]; toolScopeBoxes?: readonly { id: string }[] };
/** Whether a reply used the Diary. */
export const usedDiary = (m: DiaryTrace): boolean => !!m.toolCalls?.some((c) => isDiaryTool(c.name));
/** Whether a reply had the Diary among its tools. */
export const mayUseDiary = (m: DiaryTrace): boolean => usedDiary(m) || !!m.toolScopeBoxes?.some((b) => isDiaryTool(b.id));

// ── A reply's own steps, kept in the order they happened ──

const STATUS_STEP: Record<string, StepMark['type']> = { readingImages: 'looking', compactingOlder: 'shortening', compactingTools: 'shortening' };

/** Writes down a reply's steps while its events arrive. */
export function createStepLog(now: () => number = Date.now) {
  const marks: StepMark[] = [];
  const add = (m: Omit<StepMark, 'id' | 'since'>) => { const mark = { ...m, id: `s${marks.length + 1}`, since: now() }; marks.push(mark); return mark; };
  /** Anything but a tool is over as soon as something else happens; a tool ends with its own result. */
  const others = (keep?: StepMark) => { for (const m of marks) if (m !== keep && m.type !== 'tool' && m.until === undefined) m.until = now(); };
  const callMark = (call: number) => marks.find((m) => m.type === 'tool' && m.call === call);
  return {
    /** Thinking grew to `to` characters from `from`. */
    thinking(from: number, to: number) {
      const last = marks[marks.length - 1];
      if (last?.type === 'thinking') { last.to = to; delete last.until; others(last); return; }
      others();
      add({ type: 'thinking', from, to });
    },
    answer() { others(); },
    /** True when this status is a step of its own. */
    status(id: unknown): boolean {
      const type = typeof id === 'string' && Object.hasOwn(STATUS_STEP, id) ? STATUS_STEP[id] : undefined;
      if (!type) return false;
      const last = marks[marks.length - 1];
      if (last?.type === type && last.until === undefined) return true;
      others();
      add({ type });
      return true;
    },
    tool(call: number) { others(); if (!callMark(call)) add({ type: 'tool', call }); },
    result(call: number) { others(); const m = callMark(call) ?? add({ type: 'tool', call }); m.until = now(); },
    /** The steps so far. `calls` is the stream's own list, which can have gaps; the reply's list has none. */
    marks(calls: readonly unknown[] = []): StepMark[] {
      return marks.map((m) => (m.call === undefined ? { ...m } : { ...m, call: calls.slice(0, m.call).filter(Boolean).length }));
    },
  };
}

/** Once a reply is over, so is each of its steps. */
export const endSteps = (marks: StepMark[] | undefined, now = Date.now()): StepMark[] | undefined => marks?.map((m) => (m.until === undefined ? { ...m, until: now } : m));

/** The server's own rule for a result that is an error (chat.cjs): several refusals come as a plain result with no flag. Only whether, never the text. */
const isErrorResult = (call: Pick<ToolCallView, 'result'>): boolean => typeof call.result === 'string' && /^ERROR\b/.test(call.result);

/** How a call ended that did not do what it is named after. Nobody declined a card that ran out of time. */
function callEnd(call: ToolCallView, live: boolean, ranOut: boolean): StepEnd | undefined {
  switch (call.status) {
    case 'denied': return ranOut ? 'unfinished' : 'declined';
    case 'error': return 'failed';
    case 'stopped': return 'unfinished';
    case 'running': case 'pending': return live ? undefined : 'unfinished';
    default: return isErrorResult(call) ? 'failed' : undefined;
  }
}

type Reply = { reasoning?: string; reasoningMs?: number; toolCalls?: ToolCallView[]; steps?: StepMark[] };

function callStep(id: string, call: ToolCallView, { live, ranOut = false, label }: StepOpts, mark?: StepMark): LiveStep {
  const diary = isDiaryTool(call.name);
  const waiting = call.status === 'pending';
  const kind = diary ? 'diary' : waiting ? 'asking' : toolKind(call.name);
  const running = call.status === 'running' || waiting;
  const ended = callEnd(call, live, ranOut);
  return {
    id, kind, call,
    ...(ended ? { ended } : {}),
    ...(diary ? { diary: diaryWord(call, live, ended) } : {}),
    detail: kind === 'asking' ? null : toolDetail(kind, call, label),
    state: running ? (live ? 'open' : 'stopped') : ended === 'failed' ? 'failed' : call.status === 'stopped' || call.status === 'denied' ? 'stopped' : 'done',
    since: mark?.since ?? null, until: mark?.until ?? null,
  };
}

/** `ranOut`: nobody answered this reply's cards in time. */
interface StepOpts { live: boolean; ranOut?: boolean; thoughts?: Thoughts; label: (name: string) => string }

/** A reply's steps in order. A saved reply has no times and holds its thinking in one piece, so that is one step there, before its tools. */
export function replySteps(m: Reply, opts: StepOpts): LiveStep[] {
  const calls = m.toolCalls ?? [];
  const reasoning = m.reasoning ?? '';
  const marks = m.steps ?? [];
  const steps: LiveStep[] = [];
  const thought = (id: string, text: string, open: boolean, since: number | null, until: number | null): LiveStep => ({
    id, kind: 'thinking', thought: text, detail: latestThought(text, !open), state: open ? 'open' : 'done', since, until,
  });
  if (reasoning.trim() && !marks.some((x) => x.type === 'thinking')) steps.push(thought('thinking', reasoning, false, null, null));
  const seen = new Set<number>();
  for (const x of marks) {
    const open = opts.live && x.until === undefined;
    if (x.type === 'thinking') {
      const text = reasoning.slice(x.from, x.to);
      if (text.trim()) steps.push(thought(x.id, text, open, x.since, x.until ?? null));
    } else if (x.type === 'tool') {
      const call = x.call === undefined ? undefined : calls[x.call];
      if (call) { seen.add(x.call!); steps.push(callStep(x.id, call, opts, x)); }
    } else steps.push({ id: x.id, kind: x.type, detail: null, state: open ? 'open' : 'done', since: x.since, until: x.until ?? null });
  }
  calls.forEach((call, i) => { if (!seen.has(i)) steps.push(callStep(`call-${i}`, call, opts)); });
  return hideForDiary(steps, opts.thoughts);
}

/** The step the one line shows: the newest open one, else the last, until the next begins. A question to the person goes first. */
export function lineStep(steps: readonly LiveStep[]): LiveStep | null {
  const open = steps.filter((s) => s.state === 'open');
  return open.find((s) => s.kind === 'asking' || s.diary === 'asking') ?? open[open.length - 1] ?? steps[steps.length - 1] ?? null;
}

/** Whole seconds from the first step's start to the last one's end; null when any of it is not known, or when
 *  it was less than one. */
export function stepsSeconds(steps: readonly LiveStep[]): number | null {
  if (!steps.length || steps.some((s) => s.since === null || s.until === null)) return null;
  const ms = Math.max(...steps.map((s) => s.until!)) - Math.min(...steps.map((s) => s.since!));
  return ms < 1000 ? null : Math.round(ms / 1000);
}

// ── Novie's own steps: `step` events, version 1 ──

const NOVIE_STEPS_MAX = 500;

/** One `step` event (or one of the open steps in `status`), checked field by field; anything else is null. */
export function readStep(raw: unknown): (LiveStep & { state: 'open' | 'done' | 'failed' }) | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  if (o.v !== undefined && o.v !== 1) return null;
  if (o.event !== undefined && o.event !== 'step') return null;
  if (typeof o.step !== 'string' || !o.step || o.step.length > 200 || typeof o.kind !== 'string') return null;
  const state = o.state === 'started' || o.state === 'update' ? 'open' : o.state === 'done' || o.state === 'failed' ? o.state : null;
  if (!state) return null;
  const title = oneLine(o.title) ?? undefined;
  const known = (STEP_KINDS as readonly string[]).includes(o.kind) ? o.kind as StepKind : null;
  // An unknown kind that names the Diary is treated as the Diary.
  const kind = known ?? (isDiaryTool(`${o.kind} ${title ?? ''}`) ? 'diary' : 'other');
  if (kind === 'other' && !title) return null;
  const detail = kind === 'diary' ? null
    : kind === 'tool' ? oneLine(typeof o.detail === 'string' ? bareToolName(o.detail).replace(/_/g, ' ') : null)
    : oneLine(o.detail, kind === 'thinking' ? THOUGHT_MAX : DETAIL_MAX);
  return { id: o.step, kind, ...(kind === 'other' ? { title } : {}), detail, state, ...(state === 'failed' ? { ended: 'failed' as const } : {}),
    // Her event does not say whether she read or wrote.
    ...(kind === 'diary' ? { diary: state === 'open' ? 'using' as const : state === 'failed' ? 'unfinished' as const : 'used' as const } : {}),
    since: typeof o.since === 'number' && Number.isFinite(o.since) && o.since > 0 ? o.since : null, until: null };
}

/** The same `step` replaces the one before; a new one goes to the end. */
export function applyStep(steps: LiveStep[], raw: unknown, opts: { thoughts?: Thoughts; now?: number } = {}): LiveStep[] {
  const step = readStep(raw);
  if (!step) return steps;
  const now = opts.now ?? Date.now();
  const before = steps.find((s) => s.id === step.id);
  // A step that has ended stays ended: a late `update` must not open it again.
  if (before && before.state !== 'open' && step.state === 'open') return steps;
  const next: LiveStep = { ...step, since: step.since ?? before?.since ?? now, until: step.state === 'open' ? null : now };
  const all = before ? steps.map((s) => (s === before ? next : s)) : [...steps, next].slice(-NOVIE_STEPS_MAX);
  return hideForDiary(all, opts.thoughts);
}

/** When the answer ends, every open step is over, also without its own end. */
export const endNovieSteps = (steps: LiveStep[], now = Date.now()): LiveStep[] => steps.map((s) => (s.state === 'open' ? { ...s, state: 'done', until: now, ...(s.kind === 'diary' ? { diary: 'used' as const } : {}) } : s));
