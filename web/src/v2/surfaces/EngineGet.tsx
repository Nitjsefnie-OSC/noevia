import { useEffect, useId, useRef, useState, type KeyboardEvent } from 'react';
import { ChevronDown, ChevronRight, ExternalLink, Loader2, ShieldAlert, Square } from 'lucide-react';
import { safeLocal } from '../../shared/safe-storage';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { fetchBudget } from '../data/engine-admin';
import { fetchDownloadJobs, fetchModelsDir, fetchRepoPreview, startDownload, type GetModelError, type RepoPreview } from '../data/engine-api';
import { fetchDevices } from '../data/engine-devices';
import { autoBudget, engineMachine } from '../data/engine-health';
import { downloadBody, isWantedChoice, looksLikeLink, parseModelPaste, type PasteResult, type RepoChoice } from '../data/hf-paste';
import { fetchModelCard, fetchModelPlan, fetchServerHardware, findMatchingChoice, findMatchingOption, hubSearchUrl, notifyDownloadsChanged, resultFitVerdict, searchHub, type CardFacts, type HubOption, type HubResult, type ParsedVerdict, type PlanAnswer, type SearchFitVerdict } from '../data/model-catalog';
import { MIB, PLACEMENTS, bestChoice, hardwareFromServer, hardwareOf, placeFit, planFit, remainingBytes, shownWhenFitOnly, type Fit, type Hardware, type Placement } from '../data/model-fit';
import { useT, type V2Key } from '../i18n';
import { formatSizeGB } from '../i18n/format';
import '../i18n/engine';
import '../i18n/common';
import { plainError } from '../lib/errors';
import { cn } from '../lib/utils';

// "Get a model": one bar, used by the Models page (#/engine/get) and by the AI pane's Available view. It takes a pasted Hugging Face link or id (a repository,
// one of its files, owner/name:QUANT, or a direct https .gguf link) and searches Hugging Face through the server as the person types. Each file shows its size
// and how it fits the engine machine under the chosen placement (one card, or all cards); one file is suggested. A download starts only after the approve
// dialog. Administrators only (the pages decide). The browser never calls the hub: the link to huggingface.co is a plain link the person may follow.

/** Sizes in decimal GB, one decimal, the same way the model list prints a model's size. */
const size = (bytes: number) => formatSizeGB(bytes / 1e9);
const baseName = (p: string) => (p.split('/').pop() ?? p).toLowerCase();
/** How long the person must stop typing before a search is sent, and the fewest characters worth sending. */
export const SEARCH_DEBOUNCE_MS = 300;
export const SEARCH_MIN_CHARS = 2;
export const PLACEMENT_KEY = 'noevia.v2.models.placement';

type Translate = ReturnType<typeof useT>;
type Want = { file: string | null; quant: string | null };
type Look =
  | { state: 'idle' }
  /** A link is being typed: nothing is opened until Enter (or a paste), so a half-typed link is never an error. */
  | { state: 'link' }
  | { state: 'failed'; text: string; retry: boolean }
  | { state: 'ready'; q: string; results: HubResult[]; found: number; hiddenUntrusted: number; want?: Want };
type Files = { state: 'loading' } | { state: 'failed'; text: string } | { state: 'ready'; preview: RepoPreview };
type Asking =
  | { kind: 'file'; repo: string; owner: string; trusted: boolean | null; choice: RepoChoice; fit: Fit; fitVerdict: ParsedVerdict }
  | { kind: 'url'; url: string; filename: string; host: string };

const PASTE_ERROR: Record<Extract<PasteResult, { kind: 'error' }>['reason'], V2Key> = {
  empty: 'engine.get.errEmpty', notModel: 'engine.get.errNotModel', badRepo: 'engine.get.errBadRepo', notGguf: 'engine.get.errNotGguf', insecure: 'engine.get.errInsecure',
  credentials: 'engine.get.errCredentials', badFile: 'engine.get.errBadFile',
};
const MODE_KEY: Record<Placement, { name: V2Key; hint: V2Key }> = {
  'single-gpu': { name: 'ai.models.mode.single', hint: 'ai.models.mode.singleHint' },
  'all-gpus': { name: 'ai.models.mode.all', hint: 'ai.models.mode.allHint' },
};

/** Why a repository's files could not be read, as a sentence: which refusal it was decides it (never the service's raw error). */
function lookupError(t: Translate, e: unknown, repo: string): string {
  const err = e as GetModelError;
  return err?.code === 'rateLimited' ? t('engine.get.errRateLimited')
    : err?.code === 'hubUnreachable' ? t('engine.get.errHubDown')
      : err?.code === 'repoUnavailable' || err?.status === 404 ? t('engine.get.errNoRepo', { repo })
        : err?.status === 401 || err?.status === 403 ? t('engine.api.adminOnly') : plainError(e, t('engine.get.errLookup'));
}
function searchError(t: Translate, e: unknown): string {
  const err = e as GetModelError;
  return err?.code === 'rateLimited' ? t('engine.get.errRateLimited')
    : err?.code === 'hubUnreachable' ? t('engine.get.errHubDown')
      : err?.status === 401 || err?.status === 403 ? t('engine.api.adminOnly') : t('ai.models.search.failed');
}

const FIT_VARIANT: Record<Fit['verdict'], 'success' | 'warning' | 'destructive' | 'outline'> = { fits: 'success', tight: 'warning', tooBig: 'destructive', unknown: 'outline' };
const FIT_WORD: Record<Fit['verdict'], V2Key> = { fits: 'ai.models.fit.fits', tight: 'ai.models.fit.tight', tooBig: 'ai.models.fit.tooBig', unknown: 'ai.models.fit.unknown' };

const VERDICT_VARIANT: Record<SearchFitVerdict, 'success' | 'warning' | 'destructive' | 'outline'> = {
  beside: 'success',
  instead: 'warning',
  does_not_fit: 'destructive',
  unknown: 'outline',
};
const VERDICT_WORD: Record<SearchFitVerdict, V2Key> = {
  beside: 'ai.models.verdict.beside',
  instead: 'ai.models.verdict.instead',
  does_not_fit: 'ai.models.verdict.doesNotFit',
  unknown: 'ai.models.verdict.unknown',
};

/** PR #4925 server fit verdict: fits beside the loaded model / fits only instead of the loaded model / too big for your cards / not checked yet. */
export function ServerFitBadge({ verdict }: { verdict: SearchFitVerdict }) {
  const t = useT();
  return (
    <span data-fit-verdict={verdict} className="inline-flex min-w-0">
      <Badge data-fit-chip variant={VERDICT_VARIANT[verdict]} className="whitespace-normal">{t(VERDICT_WORD[verdict])}</Badge>
    </span>
  );
}

/** How one file fits under the chosen placement: "Fits GPU1", "GPU0 + 6.0 GB RAM", "Too big", with the reason where the chip does not say it all. */
export function FitLine({ fit, machine }: { fit: Fit; machine: string }) {
  const t = useT();
  const cards = fit.gpus?.length ? fit.gpus.map((i) => `GPU${i}`).join(' + ') : t('ai.models.gpuMemory');
  const chip = fit.reason === 'gpu' ? t('ai.models.chip.fits', { where: cards })
    : fit.reason === 'ramSpill' ? t('ai.models.chip.spill', { where: cards, ram: size(fit.ramBytes ?? 0) })
      : fit.reason === 'ramOnly' ? t('ai.models.chip.ramOnly', { ram: size(fit.ramBytes ?? 0) })
        : t(FIT_WORD[fit.verdict]);
  const why = fit.reason === 'needs' ? t('ai.models.why.needs', { need: size(fit.needBytes ?? 0), have: size(fit.haveBytes ?? 0), machine })
    : fit.reason === 'noSize' || fit.reason === 'noReading' || fit.reason === 'service' ? t(`ai.models.why.${fit.reason}` as V2Key, { machine }) : '';
  return (
    <span data-fit={fit.verdict} className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
      <Badge data-fit-chip variant={FIT_VARIANT[fit.verdict]} className="whitespace-normal">{chip}</Badge>
      {why && <span data-fit-why className="text-xs text-fg-muted">{why}</span>}
    </span>
  );
}

/** The two placements, as radios (arrow keys move between them). */
function PlacementPicker({ value, onChange }: { value: Placement; onChange: (p: Placement) => void }) {
  const t = useT();
  return (
    <fieldset data-placement className="flex min-w-0 flex-col gap-1.5">
      <legend className="mb-1.5 text-xs text-fg-muted">{t('ai.models.mode.label')}</legend>
      <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
        {PLACEMENTS.map((p) => (
          <label key={p} className={cn('flex min-h-touch cursor-pointer items-start gap-2.5 rounded-lg px-3 py-2', value === p ? 'bg-selected' : 'bg-field hover:bg-hover')}>
            <input type="radio" name="v2-placement" value={p} checked={value === p} onChange={() => onChange(p)} className="mt-1 shrink-0" />
            <span className="flex min-w-0 flex-col">
              <span className="text-sm font-medium text-fg">{t(MODE_KEY[p].name)}</span>
              <span className="text-xs text-fg-subtle max-sm:sr-only">{t(MODE_KEY[p].hint)}</span>
            </span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}

/** "Settings from the model card" for the selected file. Nothing is shown while it loads, or when the server has nothing to say (404 and the like). */
function CardSettings({ repo, file }: { repo: string; file: string }) {
  const t = useT();
  const [card, setCard] = useState<{ key: string; facts: CardFacts } | null>(null);
  const key = `${repo}\n${file}`;
  useEffect(() => {
    const stop = new AbortController();
    fetchModelCard(repo, file, stop.signal).then((facts) => { if (!stop.signal.aborted) setCard(facts ? { key, facts } : null); }).catch(() => undefined);
    return () => stop.abort();
  }, [repo, file]); // eslint-disable-line react-hooks/exhaustive-deps
  if (!card || card.key !== key) return null;
  const c = card.facts;
  const rows: [string, string][] = [
    ...Object.entries(c.sampling).map(([k, v]): [string, string] => [k, String(v)]),
    ...(c.contextLength ? [[t('ai.models.card.context'), t('ai.models.card.tokens', { n: String(c.contextLength) })] as [string, string]] : []),
    ...(c.chatTemplate !== null ? [[t('ai.models.card.template'), t(c.chatTemplate ? 'ai.models.card.templateYes' : 'ai.models.card.templateNo')] as [string, string]] : []),
    ...(c.kind ? [[t('ai.models.card.kind'), c.kind] as [string, string]] : []),
  ];
  return (
    <div data-card-settings className="mx-2 mb-3 flex flex-col gap-2 rounded-md bg-field px-3 py-2 sm:ml-9 sm:mr-3">
      <h4 className="text-xs font-medium text-fg">{t('ai.models.card.title')}</h4>
      <dl className="grid grid-cols-1 gap-x-4 gap-y-2 text-xs sm:grid-cols-3">
        {rows.map(([name, value]) => (
          <div key={name} className="min-w-0"><dt className="break-words text-fg-subtle">{name}</dt><dd className="break-words tabular-nums text-fg">{value}</dd></div>
        ))}
      </dl>
    </div>
  );
}

/** The server's plan for the selected file under the chosen placement. Null while it is on its way. An answer for another file or placement is never shown. */
function usePlan(repo: string, file: string | null, mode: Placement): PlanAnswer | null {
  const [got, setGot] = useState<{ key: string; answer: PlanAnswer } | null>(null);
  const key = file ? `${repo}\n${file}\n${mode}` : '';
  useEffect(() => {
    if (!file) return;
    const stop = new AbortController();
    fetchModelPlan(repo, file, mode, stop.signal).then((answer) => { if (!stop.signal.aborted) setGot({ key, answer }); })
      .catch(() => { if (!stop.signal.aborted) setGot({ key, answer: { state: 'failed' } }); });
    return () => stop.abort();
  }, [repo, file, mode]); // eslint-disable-line react-hooks/exhaustive-deps
  return got && got.key === key ? got.answer : null;
}

const mib = (n: number) => size(n * MIB);
const cardNames = (list: number[]) => list.map((i) => `GPU${i}`).join(' + ');

/** "The server's plan": fits or not, where it runs, which card stays free, the memory it expects and why. Absent server: nothing at all. */
function PlanSection({ answer }: { answer: PlanAnswer | null }) {
  const t = useT();
  if (!answer || answer.state === 'absent') return null;
  if (answer.state === 'failed') return <p data-plan-failed className="px-3 pb-3 text-xs text-fg-muted sm:pl-9">{t('ai.models.plan.failed')}</p>;
  const p = answer.plan;
  return (
    <div data-plan={p.fits ? 'fits' : 'no'} className="mx-2 mb-3 flex flex-col gap-1.5 rounded-md bg-field px-3 py-2 text-xs sm:ml-9 sm:mr-3">
      <h4 className="flex flex-wrap items-center gap-2 font-medium text-fg">
        {t('ai.models.plan.title')}
        <Badge variant={p.fits ? 'success' : 'destructive'}>{t(p.fits ? 'ai.models.fit.fits' : 'ai.models.plan.noFit')}</Badge>
      </h4>
      {p.problem && <p data-plan-problem className="break-words text-fg">{p.problem}</p>}
      {p.fits && p.keptFree.length > 0 && <p data-plan-free className="text-fg-muted">{t('ai.models.plan.keptFree', { cards: cardNames(p.keptFree) })}</p>}
      {p.estimate && (p.estimate.gpuMib > 0 || p.estimate.ramMib > 0) && (
        <p data-plan-estimate className="tabular-nums text-fg-muted">
          {t('ai.models.plan.estimate', { gpu: mib(p.estimate.gpuMib), ram: mib(p.estimate.ramMib) })}{' '}
          {p.estimate.weightsMib > 0 && t('ai.models.plan.parts', { weights: mib(p.estimate.weightsMib), context: mib(p.estimate.kvMib) })}
        </p>
      )}
      {p.reasons.length > 0 && (
        <details data-plan-reasons>
          <summary className="min-h-touch cursor-pointer content-center rounded-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring">{t('ai.models.plan.why')}</summary>
          {/* The server writes these lines (English), so they are shown as written. */}
          <ul lang="en" className="flex flex-col gap-1 pb-1">
            {p.reasons.map((r, i) => (
              <li key={`${r.knob}-${i}`} className="break-words text-fg-muted">
                <span className="font-medium text-fg">{r.knob}{r.value ? ` ${r.value}` : ''}</span>: {r.why}
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

/** The Models page's "Get a model" section. */
export function GetModel({ machine, onQueued }: { machine: string | null; onQueued?: () => void }) {
  const t = useT();
  return (
    <section aria-labelledby="v2-get-title" className="flex min-w-0 flex-col gap-3">
      <div>
        <h2 id="v2-get-title" className="text-sm font-medium text-fg">{t('engine.get.title')}</h2>
        <p className="text-xs text-fg-subtle">{t('engine.get.oneBarHint')}</p>
      </div>
      <ModelSearch machine={machine ?? t('ai.models.engineMachine')} fitOnly={false} progress="below" onQueued={onQueued} />
    </section>
  );
}

/** The bar, its results and the approve dialog. `fitOnly` hides what is known not to fit; `progress` says where a queued download is followed. */
export function ModelSearch({ machine, fitOnly, progress, onQueued }: { machine: string; fitOnly: boolean; progress: 'below' | 'tray'; onQueued?: () => void }) {
  const t = useT();
  const [q, setQ] = useState('');
  const [look, setLook] = useState<Look>({ state: 'idle' });
  const [searching, setSearching] = useState(false);
  const [searchStopped, setSearchStopped] = useState(false);
  const [open, setOpen] = useState<Record<string, Files>>({});
  const [picked, setPicked] = useState<Record<string, string>>({});
  const [done, setDone] = useState<Record<string, number>>({});
  const [asking, setAsking] = useState<Asking | null>(null);
  const [untrustedOk, setUntrustedOk] = useState(false);
  const [dir, setDir] = useState<{ path: string | null; free: number | null } | null>(null);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [hw, setHw] = useState<Hardware | null>(null);
  const [chosen, setMode] = useState<Placement>(() => (safeLocal.get(PLACEMENT_KEY) === 'all-gpus' ? 'all-gpus' : 'single-gpu'));
  // A choice of placement is offered only where the server can plan one. Elsewhere there is nothing to choose: the estimate counts every card.
  const [placeable, setPlaceable] = useState(false);
  const mode: Placement = placeable ? chosen : 'all-gpus';
  // Only the newest search or pasted link answers, even when an older one comes back later; the request in flight is also stopped.
  const asked = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const flight = useRef<AbortController | null>(null);
  const trustedRef = useRef<Set<string>>(new Set());
  const field = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);

  /** Drops whatever is waiting to be sent or still on its way. */
  const stop = () => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = null;
    flight.current?.abort();
    flight.current = null;
    asked.current += 1;
    setSearching(false);
  };
  useEffect(() => () => { if (timer.current) clearTimeout(timer.current); flight.current?.abort(); asked.current += 1; }, []);
  // The engine machine's memory, read once: the server's own hardware answer, else the cards (S4 readings) and the RAM share of the automatic budget.
  useEffect(() => {
    let live = true;
    void Promise.all([fetchServerHardware().catch(() => null), fetchDevices().catch(() => null), fetchBudget().catch(() => null)]).then(([server, d, b]) => {
      if (!live) return;
      const m = d && d.available ? engineMachine(d.reading, null) : null;
      const read = hardwareFromServer(server);
      setPlaceable(!!read);
      setHw(read ?? hardwareOf(m, autoBudget(b)) ?? { cards: [], ramBytes: null });
    });
    return () => { live = false; };
  }, []);

  const chooseMode = (p: Placement) => { setMode(p); setPicked({}); safeLocal.set(PLACEMENT_KEY, p); };
  const readFiles = (repo: string) => {
    setOpen((o) => ({ ...o, [repo]: { state: 'loading' } }));
    // What is on disk of a running download, so "left to download" is the real rest (A3).
    void fetchDownloadJobs().then((jobs) => setDone((d) => ({ ...d, ...Object.fromEntries(jobs.filter((j) => j.done !== null).map((j) => [baseName(j.filename), j.done ?? 0])) }))).catch(() => undefined);
    fetchRepoPreview(repo).then((preview) => setOpen((o) => (o[repo] ? { ...o, [repo]: { state: 'ready', preview } } : o)))
      .catch((e: unknown) => setOpen((o) => (o[repo] ? { ...o, [repo]: { state: 'failed', text: lookupError(t, e, repo) } } : o)));
  };
  const ask = (a: Asking) => {
    setAsking(a); setUntrustedOk(false); setResult(null);
    if (!dir || (dir.path === null && dir.free === null)) void fetchModelsDir().then(setDir);
  };

  /** A repository: its files right away, as the one result, with what was pasted marked. */
  const openRepo = (text: string, repo: string, want: Want) => {
    const owner = repo.includes('/') ? repo.slice(0, repo.indexOf('/')) : '';
    const trusted = trustedRef.current.size > 0 && owner ? trustedRef.current.has(owner.toLowerCase()) : null;
    setSearchStopped(false);
    setPicked(({ [repo]: _old, ...rest }) => rest);
    setLook({
      state: 'ready', q: text,
      results: [{ repo, owner, downloads: 0, have: [], smallest: null, trusted, suggested: null, options: [], smallestFitVerdict: { state: 'absent' } }],
      found: 1, hiddenUntrusted: 0, want,
    });
    readFiles(repo);
  };
  const search = async (text: string, options?: { trustedOnly?: boolean }) => {
    const mine = ++asked.current;
    const request = new AbortController();
    flight.current = request;
    setSearchStopped(false);
    setLook((prev) => (prev.state === 'failed' ? { state: 'idle' } : prev));
    setSearching(true);
    try {
      const answer = await searchHub(text, request.signal, options);
      if (mine === asked.current) {
        if (answer.trustedList.length > 0) trustedRef.current = new Set(answer.trustedList);
        setLook({ state: 'ready', q: text, results: answer.results, found: answer.found, hiddenUntrusted: answer.hiddenUntrusted });
        setSearching(false);
      }
    } catch (e) {
      if (mine === asked.current) { setLook({ state: 'failed', text: searchError(t, e), retry: true }); setSearching(false); }
    }
  };
  /** Enter, the Search button or a paste: a link or an id is opened now, anything else is searched now. */
  const submit = (value: string) => {
    const text = value.trim();
    if (!text) return;
    stop();
    setSearchStopped(false);
    setResult(null);
    const pasted = parseModelPaste(text);
    if (looksLikeLink(text) || pasted.kind !== 'error') {
      if (pasted.kind === 'error') { setLook({ state: 'failed', text: t(PASTE_ERROR[pasted.reason]), retry: false }); return; }
      if (pasted.kind === 'url') { setLook({ state: 'idle' }); ask({ kind: 'url', url: pasted.url, filename: pasted.filename, host: pasted.host }); return; }
      openRepo(text, pasted.repo, { file: pasted.file, quant: pasted.quant });
      return;
    }
    void search(text);
  };
  /** Typing: search after a short pause. A link waits for Enter; owner/name:QUANT or owner/name/file.gguf opens that repository. */
  const type = (value: string) => {
    setQ(value);
    stop();
    setSearchStopped(false);
    const text = value.trim();
    if (text.length < SEARCH_MIN_CHARS) { setLook({ state: 'idle' }); return; }
    if (looksLikeLink(text)) { setLook({ state: 'link' }); return; }
    if (look.state === 'failed' || look.state === 'link') setLook({ state: 'idle' });
    timer.current = setTimeout(() => {
      timer.current = null;
      const named = parseModelPaste(text);
      if (named.kind === 'hf' && (named.file || named.quant)) { openRepo(text, named.repo, { file: named.file, quant: named.quant }); return; }
      void search(text);
    }, SEARCH_DEBOUNCE_MS);
  };
  const toggle = (repo: string) => {
    if (open[repo]) { setOpen(({ [repo]: _gone, ...rest }) => rest); return; }
    readFiles(repo);
  };
  const resultButtons = () => Array.from(list.current?.querySelectorAll<HTMLButtonElement>('[data-result-button]') ?? []);
  const fieldKeys = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'ArrowDown') { const first = resultButtons()[0]; if (first) { e.preventDefault(); first.focus(); } return; }
    if (e.key === 'Escape' && q) { e.preventDefault(); type(''); }
  };
  const listKeys = (e: KeyboardEvent<HTMLUListElement>) => {
    if (e.key === 'Escape') { e.preventDefault(); field.current?.focus(); return; }
    const buttons = resultButtons();
    const at = buttons.indexOf(e.target as HTMLButtonElement);
    if (at < 0 || (e.key !== 'ArrowDown' && e.key !== 'ArrowUp')) return;
    e.preventDefault();
    if (e.key === 'ArrowUp' && at === 0) field.current?.focus();
    else buttons[Math.min(buttons.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1))]?.focus();
  };

  const confirm = async () => {
    if (!asking || busy) return;
    const requiresSecondYes = asking.kind === 'url' || asking.trusted !== true;
    if (requiresSecondYes && !untrustedOk) return;
    setBusy(true);
    const label = asking.kind === 'url' ? asking.filename : asking.choice.path.split('/').pop() ?? asking.choice.path;
    try {
      const body = asking.kind === 'url' ? { url: asking.url, filename: asking.filename } : downloadBody(asking.repo, asking.choice);
      // `placement` is optional for the server: one that does not know it ignores it.
      const queued = await startDownload(placeable ? { ...body, placement: mode } : body);
      notifyDownloadsChanged();
      onQueued?.();
      const text = queued.length === 0
        ? t('ai.models.alreadyQueued', { file: label })
        : progress === 'tray'
          ? t('ai.models.queued')
          : queued.length > 1
            ? t('engine.get.queuedWith', { file: label, n: String(queued.length - 1) })
            : t('engine.get.queued', { file: label });
      setResult({ ok: true, text });
      if (asking.kind === 'url') setQ('');
    } catch (e) {
      const err = e as GetModelError;
      setResult({ ok: false, text: err.status === 409 || err.status === 503 ? t('engine.get.errBusy') : err.status === 401 || err.status === 403 ? t('engine.api.adminOnly') : t('ai.models.startFailed') });
    } finally { setBusy(false); setAsking(null); setUntrustedOk(false); }
  };

  const want = look.state === 'ready' ? look.want : undefined;
  // Never take a fit verdict from the search response's fixed 6 GB `fits` boolean: use PR #4925's `fitVerdict` when present, else real hardware/plan for fitOnly.
  const results = look.state === 'ready' ? look.results.filter((r) => {
    if (!!want || r.have.length > 0 || r.smallestFitVerdict.state === 'invalid') return true;
    // As long as its smallest version fits, the model has one that does, whatever the suggested one needs.
    const v = r.smallestFitVerdict.state === 'known' ? r.smallestFitVerdict.verdict : resultFitVerdict(r);
    if (v !== null) return !fitOnly || v !== 'does_not_fit';
    if (r.suggested?.fitVerdict.state === 'invalid') return true;
    return shownWhenFitOnly(placeFit(r.smallest, hw, mode), fitOnly);
  }) : [];
  const hiddenByFit = look.state === 'ready' ? Math.max(0, look.results.length - results.length) : 0;
  const hiddenUntrusted = look.state === 'ready' ? look.hiddenUntrusted : 0;
  const askBytes = asking?.kind === 'file' ? asking.choice.bytes : null;
  const noRoom = askBytes !== null && dir?.free != null && askBytes > dir.free;
  // Require a second yes whenever the publisher is NOT positively verified as trusted (untrusted, unknown/pasted link, or direct URL).
  const needsUntrustedYes = !!asking && (asking.kind === 'url' || asking.trusted !== true);
  const trustState: 'untrusted' | 'unknown' = asking?.kind === 'file' && asking.trusted === false ? 'untrusted' : 'unknown';
  const trustOwner = asking?.kind === 'url' ? asking.host : (asking?.owner || asking?.repo || '');
  return (
    <div className="flex min-w-0 flex-col gap-3">
      <form role="search" className="flex gap-2" onSubmit={(e) => { e.preventDefault(); submit(q); }}>
        <Input ref={field} data-hub-search type="text" enterKeyHint="search" aria-label={t('ai.models.search.label')} placeholder={t('ai.models.search.placeholder')} value={q}
          aria-invalid={look.state === 'failed' && !look.retry ? true : undefined}
          onChange={(e) => type(e.target.value)}
          onKeyDown={fieldKeys}
          onPaste={(e) => {
            // A pasted link or id replaces the field and opens at once; any other text pastes as usual (and is searched as typed text).
            const text = (e.clipboardData?.getData('text') ?? '').trim();
            if (!text || (!looksLikeLink(text) && parseModelPaste(text).kind === 'error')) return;
            e.preventDefault(); setQ(text); submit(text);
          }}
          autoCapitalize="none" autoCorrect="off" autoComplete="off" spellCheck={false} className="min-h-touch min-w-0 flex-1" />
        <Button type="submit" variant="secondary" className="min-h-touch shrink-0" disabled={!q.trim()}>{t('ai.models.search.button')}</Button>
      </form>
      <p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-fg-subtle">
        <a data-hub-link href={hubSearchUrl(looksLikeLink(q) || /[:/]/.test(q) ? '' : q)} target="_blank" rel="noopener noreferrer"
          className="inline-flex min-h-touch items-center gap-1 rounded-sm text-fg underline underline-offset-2 outline-none focus-visible:ring-2 focus-visible:ring-ring">
          {t('ai.models.search.hubLink')}<ExternalLink className="size-3.5" aria-hidden />
        </a>
        <span>{t('ai.models.search.hubHint')}</span>
      </p>
      {placeable && <PlacementPicker value={mode} onChange={chooseMode} />}
      <div aria-live="polite" className="flex flex-col gap-2 empty:hidden">
        {searching && (
          <div role="status" data-searching className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-surface px-3 py-2 text-sm text-fg-muted">
            <span className="flex min-w-0 items-center gap-2">
              <Loader2 className="size-4 shrink-0 motion-safe:animate-spin" aria-hidden />
              <span className="min-w-0 break-words">{t('ai.models.search.busy')}</span>
            </span>
            <Button type="button" size="sm" variant="outline" data-search-stop className="min-h-touch shrink-0" onClick={() => { stop(); setSearchStopped(true); }}>
              <Square className="mr-1.5 size-3" aria-hidden />
              {t('ai.models.search.stop')}
            </Button>
          </div>
        )}
        {!searching && searchStopped && <p role="status" data-search-stopped className="text-sm text-fg-subtle">{t('ai.models.search.stopped')}</p>}
        {look.state === 'link' && <p className="text-sm text-fg-subtle">{t('ai.models.search.linkHint')}</p>}
        {look.state === 'failed' && (
          <div className="flex flex-wrap items-center gap-2">
            <p role="alert" className="text-sm text-danger">{look.text}</p>
            {look.retry && <Button size="sm" variant="outline" className="min-h-touch" onClick={() => submit(q)}>{t('common.tryAgain')}</Button>}
          </div>
        )}
        {result && <p role={result.ok ? 'status' : 'alert'} data-download-result className={cn('text-sm', result.ok ? 'text-fg-muted' : 'text-danger')}>{result.text}</p>}
        {!searching && look.state === 'ready' && hiddenUntrusted > 0 && (
          <div role="status" data-hidden-untrusted className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-surface px-3 py-2 text-sm text-fg-muted">
            <span className="min-w-0 break-words">{t.plural('ai.models.search.hiddenUntrusted', hiddenUntrusted)}</span>
            <Button type="button" size="sm" variant="outline" data-show-untrusted className="min-h-touch shrink-0" onClick={() => void search(look.q, { trustedOnly: false })}>
              {t('ai.models.search.showHidden')}
            </Button>
          </div>
        )}
        {!searching && look.state === 'ready' && results.length === 0 && hiddenByFit > 0 && (
          <p role="status" data-search-filtered className="text-sm text-fg-muted">{t.plural('ai.models.search.allTooBig', hiddenByFit, { machine })}</p>
        )}
        {!searching && look.state === 'ready' && look.results.length === 0 && hiddenUntrusted === 0 && (
          <p data-search-none className="text-sm text-fg-muted">{t('ai.models.search.none', { q: look.q })}</p>
        )}
      </div>
      {results.length > 0 && (
        <ul ref={list} onKeyDown={listKeys} aria-busy={searching || undefined} className="divide-y divide-border overflow-hidden rounded-lg bg-surface">
          {results.map((r) => {
            const files = open[r.repo];
            const Chevron = files ? ChevronDown : ChevronRight;
            const serverVerdict = resultFitVerdict(r);
            return (
              <li key={r.repo} data-hub-result={r.repo} data-trusted={r.trusted === null ? undefined : String(r.trusted)} className="flex min-w-0 flex-col">
                <button type="button" data-result-button aria-expanded={!!files} aria-label={t('ai.models.expand', { repo: r.repo })} onClick={() => toggle(r.repo)}
                  className="flex min-h-touch w-full min-w-0 items-start gap-2 px-3 py-2.5 text-left outline-none hover:bg-hover focus-visible:bg-hover focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
                  <Chevron className="mt-0.5 size-4 shrink-0 text-fg-subtle" aria-hidden />
                  <span className="flex min-w-0 flex-1 flex-col gap-1">
                    <span className="truncate text-sm font-medium text-fg" title={r.repo}>{r.repo}</span>
                    {(r.trusted !== true || r.have.length > 0 || (!want && !files && serverVerdict !== null)) && (
                      <span className="flex flex-wrap items-center gap-1.5">
                        {r.trusted === false && <Badge data-untrusted-publisher="untrusted" variant="warning" className="whitespace-normal">{t('ai.models.untrustedBadge')}</Badge>}
                        {r.trusted === null && <Badge data-untrusted-publisher="unknown" variant="warning" className="whitespace-normal">{t('ai.models.unverifiedBadge')}</Badge>}
                        {r.have.length > 0 && <Badge variant="outline" className="whitespace-normal">{t('ai.models.installed', { machine })}</Badge>}
                        {!want && !files && serverVerdict !== null && (
                          <span data-result-fit={serverVerdict} className="inline-flex">
                            <ServerFitBadge verdict={serverVerdict} />
                          </span>
                        )}
                      </span>
                    )}
                  </span>
                </button>
                {files?.state === 'loading' && <p role="status" className="px-9 pb-3 text-xs text-fg-subtle">{t('ai.models.loadingQuants')}</p>}
                {files?.state === 'failed' && <p role="alert" className="px-9 pb-3 text-xs text-danger">{files.text}</p>}
                {files?.state === 'ready' && (
                  <QuantRows repo={r.repo} owner={r.owner} trusted={r.trusted} suggested={r.suggested} searchOptions={r.options} preview={files.preview} have={r.have} done={done} hw={hw} mode={mode} placeable={placeable} machine={machine} fitOnly={fitOnly} want={want}
                    picked={picked[r.repo] ?? null} onPick={(key) => setPicked((p) => ({ ...p, [r.repo]: key }))} onDownload={ask} />
                )}
              </li>
            );
          })}
        </ul>
      )}
      <AlertDialog open={!!asking} onOpenChange={(o) => { if (!o && !busy) { setAsking(null); setUntrustedOk(false); } }}>
        <AlertDialogContent data-approve-download>
          {asking && (
            <>
              <AlertDialogHeader>
                <AlertDialogTitle className="break-words">{t('ai.models.approve.title', { file: asking.kind === 'url' ? asking.filename : `${asking.repo} · ${asking.choice.quant ?? baseName(asking.choice.path)}` })}</AlertDialogTitle>
                <AlertDialogDescription asChild>
                  <div className="flex flex-col gap-2 text-sm text-fg-muted">
                    {asking.kind === 'url' ? (
                      <>
                        <span data-approve-from className="break-all">{t('engine.get.directFrom', { host: asking.host })}</span>
                        <span>{t('engine.get.directNote')}</span>
                      </>
                    ) : (
                      <>
                        <span data-approve-size>{t('ai.models.approve.size', { size: size(asking.choice.bytes) })}</span>
                        {asking.fitVerdict.state === 'known' ? (
                          <ServerFitBadge verdict={asking.fitVerdict.verdict} />
                        ) : asking.fitVerdict.state === 'absent' ? (
                          <FitLine fit={asking.fit} machine={machine} />
                        ) : null}
                      </>
                    )}
                    {needsUntrustedYes && (
                      <div data-approve-untrusted={trustState} className="flex flex-col gap-2 rounded-md bg-field p-3 text-fg">
                        <span className="flex items-start gap-2 text-xs text-warning">
                          <ShieldAlert className="mt-0.5 size-4 shrink-0" aria-hidden />
                          <span className="min-w-0 break-words">
                            {t(trustState === 'untrusted' ? 'ai.models.approve.untrustedWarn' : 'ai.models.approve.unverifiedWarn', { owner: trustOwner, machine })}
                          </span>
                        </span>
                        <label className="flex min-h-touch cursor-pointer items-center gap-2 text-xs font-medium text-fg">
                          <input type="checkbox" data-approve-untrusted-confirm checked={untrustedOk} onChange={(e) => setUntrustedOk(e.target.checked)} className="shrink-0" />
                          <span className="min-w-0 break-words">{t('ai.models.approve.untrustedCheck', { owner: trustOwner })}</span>
                        </label>
                      </div>
                    )}
                    {asking.kind === 'file' && (asking.fitVerdict.state === 'known' ? asking.fitVerdict.verdict === 'does_not_fit' : asking.fitVerdict.state === 'absent' && asking.fit.verdict === 'tooBig') && <span data-approve-too-big className="text-danger">{t('ai.models.approve.tooBig', { machine })}</span>}
                    {placeable && <span data-approve-mode>{t('ai.models.approve.mode', { mode: t(MODE_KEY[mode].name) })}</span>}
                    <span data-approve-where>{dir?.path ? t('ai.models.approve.where', { path: dir.path, machine }) : t('ai.models.approve.whereNoPath', { machine })}</span>
                    {dir?.free != null && (noRoom
                      ? <span data-approve-no-room className="text-danger">{t('engine.get.noRoom', { free: size(dir.free) })}</span>
                      : <span>{t('ai.models.approve.free', { free: size(dir.free) })}</span>)}
                    <span className="text-xs text-fg-subtle">{t('ai.models.approve.note')}</span>
                  </div>
                </AlertDialogDescription>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel disabled={busy}>{t('common.cancel')}</AlertDialogCancel>
                <AlertDialogAction data-approve-confirm disabled={busy || noRoom || (needsUntrustedYes && !untrustedOk)} onClick={(e) => { e.preventDefault(); void confirm(); }}>{t('ai.models.approve.confirm')}</AlertDialogAction>
              </AlertDialogFooter>
            </>
          )}
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

function QuantRows({ repo, owner, trusted, suggested, searchOptions, preview, have, done, hw, mode, placeable, machine, fitOnly, want, picked, onPick, onDownload }: {
  repo: string; owner: string; trusted: boolean | null; suggested: HubOption | null; searchOptions: HubOption[]; preview: RepoPreview; have: string[]; done: Record<string, number>; hw: Hardware | null; mode: Placement; placeable: boolean; machine: string; fitOnly: boolean; want?: Want;
  picked: string | null; onPick: (key: string) => void; onDownload: (a: Asking) => void;
}) {
  const t = useT();
  const listId = useId();
  const [showAll, setShowAll] = useState(false);
  const haveSet = new Set(have.map(baseName));
  const pasted = want && (want.file || want.quant) ? want : null;
  const allOptions = suggested ? [...searchOptions, suggested] : searchOptions;
  // Never take a fit verdict from search/repo's fixed 6 GB service verdict: use PR #4925's `fitVerdict` when present, else /api/models/plan or /api/models/hardware.
  // A server that judges some versions and not this one hasn't looked at it: "not checked yet", never our own estimate beside its word (that one knows nothing of the loaded model).
  const unsaid: ParsedVerdict = allOptions.some((o) => o.fitVerdict.state !== 'absent') ? { state: 'known', verdict: 'unknown' } : { state: 'absent' };
  const fitOf = (c: RepoChoice) => placeFit(c.bytes, hw, mode);
  // The pasted file or quant is always listed, whatever the fit switch says: the owner asked for it by name.
  const rows = preview.choices.map((c) => {
    const matchedOpt = findMatchingOption(c, allOptions);
    const verdict: ParsedVerdict = matchedOpt ? matchedOpt.fitVerdict : unsaid;
    return { c, fit: fitOf(c), verdict, have: haveSet.has(baseName(c.path)), wanted: !!pasted && isWantedChoice(c, pasted) };
  }).filter((x) => {
    if (x.have || x.wanted) return true;
    if (x.verdict.state === 'known') return !fitOnly || x.verdict.verdict !== 'does_not_fit';
    if (x.verdict.state === 'invalid') return true;
    return shownWhenFitOnly(x.fit, fitOnly);
  });
  // Only the server marks a version as suggested (`r.best`). If it marked none (or its pick isn't in this list), show all as today and claim nothing.
  const suggestedChoice = suggested ? findMatchingChoice(suggested, rows.map((x) => x.c)) : null;
  const serverSuggested = suggestedChoice ? (rows.find((x) => x.c.key === suggestedChoice.key) ?? null) : null;
  const otherCount = serverSuggested ? rows.length - 1 : 0;
  const canFold = !!serverSuggested && otherCount > 0 && !pasted;
  const visibleRows = canFold && !showAll ? [serverSuggested] : rows;
  // Selected: what the person picked, else what they pasted, else the server's suggested version, else the placement pick.
  const fallbackPick = bestChoice(rows.map((x) => x.c), fitOf);
  const selected = visibleRows.find((x) => x.c.key === picked)
    ?? rows.find((x) => x.wanted)
    ?? serverSuggested
    ?? rows.find((x) => x.c.key === fallbackPick?.key)
    ?? null;
  const plan = usePlan(repo, placeable ? selected?.c.path ?? null : null, mode);
  const notes = (
    <>
      {preview.gated && <p className="px-3 pb-2 text-xs text-warning sm:pl-9">{t('engine.get.gated')}</p>}
      {pasted && !preview.choices.some((c) => isWantedChoice(c, pasted)) && (
        <p data-want-missing className="px-3 pb-2 text-xs text-warning sm:pl-9">{t('engine.get.wantMissing', { want: pasted.file ?? pasted.quant ?? '' })}</p>
      )}
    </>
  );
  if (rows.length === 0) return <>{notes}<p className="px-9 pb-3 text-xs text-fg-muted">{preview.choices.length === 0 ? t('engine.get.noFiles', { repo }) : t('ai.models.noQuants')}</p></>;
  return (
    <>
      {notes}
      <ul id={listId} role="radiogroup" aria-label={t('ai.models.quants', { repo })} className="flex flex-col gap-1 px-2 pb-2 sm:pl-9 sm:pr-3">
        {visibleRows.map(({ c, fit: estimate, verdict, have: on, wanted }) => {
          const left = remainingBytes(c.bytes, on, done[baseName(c.path)] ?? null);
          const isSelected = selected?.c.key === c.key;
          const isServerSuggested = serverSuggested?.c.key === c.key;
          // The selected file says what the server's plan says, so the chip and the plan below it never disagree.
          const fit = isSelected && plan?.state === 'ready' ? planFit(plan.plan) : estimate;
          return (
            <li key={c.key} role="presentation" data-quant-row={c.quant ?? c.key} data-wanted={wanted || undefined} data-selected={isSelected || undefined}
              className={cn('flex flex-col gap-2 rounded-md px-3 py-2 sm:flex-row sm:items-center sm:gap-x-3', isSelected ? 'bg-selected' : 'bg-field')}>
              <label className="flex min-h-touch min-w-0 flex-1 cursor-pointer items-center gap-3">
                <input type="radio" name={`v2-quant-${repo}`} className="shrink-0" checked={isSelected} onChange={() => onPick(c.key)} />
                <span className="flex min-w-0 flex-1 flex-col gap-1">
                  <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
                    <span className="break-words text-sm font-medium text-fg" title={c.path}>{c.quant ?? t('engine.get.noQuant')}</span>
                    <span data-quant-size className="text-xs tabular-nums text-fg-muted">
                      {c.bytes > 0 ? size(c.bytes) : t('ai.models.sizeUnknown')}
                      {left === 0 ? ` · ${t('ai.models.downloaded')}` : left !== null && left < c.bytes ? ` · ${t('ai.models.left', { size: size(left) })}` : ''}
                    </span>
                    {c.shards ? <span className="text-xs text-fg-subtle">{t('engine.get.parts', { n: String(c.shards) })}</span> : null}
                    {isServerSuggested && <Badge data-suggested variant="outline">{t('ai.models.best')}</Badge>}
                  </span>
                  {verdict.state === 'known' ? (
                    <ServerFitBadge verdict={verdict.verdict} />
                  ) : verdict.state === 'absent' ? (
                    <FitLine fit={fit} machine={machine} />
                  ) : null}
                </span>
              </label>
              <Button size="sm" variant={isSelected ? 'brand' : 'secondary'} className="h-auto min-h-touch max-w-full shrink-0 self-start whitespace-normal py-2 sm:self-auto" data-quant-download disabled={on || !(c.bytes > 0)}
                aria-label={t('ai.models.downloadName', { name: c.quant ?? baseName(c.path) })} onClick={() => onDownload({ kind: 'file', repo, owner, trusted, choice: c, fit, fitVerdict: verdict })}>
                {t('ai.models.download')}
              </Button>
            </li>
          );
        })}
      </ul>
      {canFold && (
        <div className="px-2 pb-2 sm:pl-9 sm:pr-3">
          <Button
            type="button"
            variant="ghost"
            size="sm"
            data-other-sizes={String(otherCount)}
            aria-expanded={showAll}
            aria-controls={listId}
            className="h-auto min-h-touch max-w-full whitespace-normal px-2 py-2 text-left text-xs text-fg-muted hover:text-fg"
            onClick={() => {
              if (showAll && serverSuggested && picked && picked !== serverSuggested.c.key) onPick(serverSuggested.c.key);
              setShowAll((v) => !v);
            }}
          >
            {showAll ? <ChevronDown className="size-3.5 shrink-0" aria-hidden /> : <ChevronRight className="size-3.5 shrink-0" aria-hidden />}
            <span>{showAll ? t('ai.models.hideOtherSizes') : t.plural('ai.models.otherSizes', otherCount)}</span>
          </Button>
        </div>
      )}
      {selected && <PlanSection answer={plan} />}
      {selected && <CardSettings repo={repo} file={selected.c.path} />}
    </>
  );
}
