// A new workflow from a person's own words. The local model drafts it, and this card says what it
// does, when it runs and every address it would send to, before anything is saved.
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { TriangleAlert } from 'lucide-react';
import { t } from '../i18n';
import '../i18n/agents';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import {
  createFlow,
  draftFlow,
  dryRunFlow,
  FlowsApiError,
  reviewFlow,
  type FlowDefinition,
  type FlowDraft,
  type FlowDryRun,
  type FlowDryStep,
  type FlowOutbound,
  type FlowSent,
  type FlowStepDefinition,
} from '../data/flows-api';
import { message } from './native-workflow-error';
import { describeCron } from './NativeWorkflowTriggers';

const MAX_ASK = 2000;
const HEADING = 'text-sm font-medium';
/** Stays at the bottom of the dialog, so saving never needs a scroll. */
export const FOOTER = 'sticky -bottom-6 -mx-6 -mb-6 flex-wrap items-center bg-popover px-6 py-4';

/** The draft's text with each `{{…}}` given by name, as ‹Web address›. */
export function namer(definition: FlowDefinition) {
  const inputs = new Map((definition.inputs ?? []).map((i) => [i.name, i.label || i.name]));
  const steps = new Map(definition.steps.map((s) => [s.id, s.name]));
  return (text: string) => text.replace(/\{\{\s*(today|input\.[a-z0-9_-]+|steps\.[a-z0-9_-]+)\s*\}\}/g, (whole: string, ref: string) => {
    const name = ref === 'today' ? t('agents.flows.out.today')
      : ref.startsWith('input.') ? inputs.get(ref.slice(6))
        : steps.has(ref.slice(6)) ? t('agents.flows.out.from', { name: steps.get(ref.slice(6)) ?? '' }) : undefined;
    return name ? `‹${name}›` : whole;
  });
}

const sentWords = (sent: FlowSent) =>
  sent.kind === 'today' ? t('agents.flows.out.today')
    : sent.kind === 'step' ? t('agents.flows.out.from', { name: sent.name })
      : t('agents.flows.out.input', { name: sent.name });

/** Where a request goes, as a sentence. */
function toWords(method: string | undefined, out: FlowOutbound | undefined, url: string): string {
  const to = out?.destination;
  const post = method === 'POST';
  if (to?.kind === 'host' && to.host) return t(post ? 'agents.flows.review.send' : 'agents.flows.review.read', { host: to.host });
  // A removed address has no name to give yet.
  if (to?.kind === 'host') return t(post ? 'agents.flows.blocked.send' : 'agents.flows.blocked.read');
  const label = to?.kind === 'input' ? to.label : url;
  return t(post ? 'agents.flows.review.sendAsked' : 'agents.flows.review.readAsked', { label });
}

/** One step in plain words; the model's question and the note's title are the draft's own text. */
function stepWords(step: FlowStepDefinition, out: FlowOutbound | undefined): string {
  if (step.kind === 'model') return t('agents.flows.review.model', { prompt: step.prompt ?? '' });
  if (step.kind === 'notify') return t('agents.flows.review.notify', { title: step.title ?? '' });
  if (step.kind === 'system_check') return t('agents.flows.review.check');
  if (step.kind === 'condition') return t('agents.flows.review.condition');
  if (step.kind === 'transform') return step.op === 'page_text' ? t('agents.flows.review.pageText') : t('agents.flows.review.text');
  return toWords(step.method, out, step.url ?? '');
}

const BLOCKED = {
  unnamed: 'agents.flows.blocked.unnamed',
  placeholder: 'agents.flows.blocked.placeholder',
  private: 'agents.flows.blocked.private',
  missing: 'agents.flows.blocked.missing',
  number: 'agents.flows.blocked.number',
} as const;

/** Why a request was not drafted. Those a workflow can never do say so; the rest ask for other words. */
const CANNOT = {
  cannot: '',
  email: 'agents.flows.refused.email',
  calendar: 'agents.flows.refused.calendar',
  devices: 'agents.flows.refused.devices',
  diary: 'agents.flows.refused.diary',
  files: 'agents.flows.refused.files',
  messaging: 'agents.flows.refused.messaging',
  weather: 'agents.flows.refused.weather',
  instructions: 'agents.flows.refused.instructions',
  next_address: 'agents.flows.refused.next_address',
  memory: 'agents.flows.refused.memory',
} as const;
const REPHRASE = {
  local_address: 'agents.flows.refused.local_address',
  once: 'agents.flows.refused.once',
  too_often: 'agents.flows.refused.too_often',
  how_often: 'agents.flows.refused.how_often',
  which_time: 'agents.flows.refused.which_time',
  which_days: 'agents.flows.refused.which_days',
  compare: 'agents.flows.refused.compare',
  json: 'agents.flows.refused.json',
} as const;

function Refused({ reason, said }: { reason: string; said: string }) {
  const box = useRef<HTMLElement>(null);
  // The dialog may be scrolled, and its footer covers the bottom of it.
  // Braces matter: scrollIntoView may return a promise, which React would call as the cleanup.
  useEffect(() => { box.current?.scrollIntoView?.({ block: 'nearest' }); }, [reason, said]);
  const rephrase = REPHRASE[reason as keyof typeof REPHRASE];
  const cannot = CANNOT[reason as keyof typeof CANNOT];
  return (
    <section ref={box} role="alert" className="flex scroll-mb-28 flex-col gap-1 rounded-lg bg-surface p-3 text-sm" data-flows-draft-refused={reason}>
      <p className="font-medium">{rephrase ? t('agents.flows.refused.rephrase') : t('agents.flows.refused.cannot')}</p>
      <p className="break-words">{rephrase ? t(rephrase) : cannot ? t(cannot) : said.replace(/^Noevia cannot do that yet\.\s*/, '')}</p>
      {!rephrase && <p className="text-fg-muted">{t('agents.flows.refused.can')}</p>}
    </section>
  );
}

/** A removed address has one field, shared by every step that waits for it. */
const slot = (out: FlowOutbound) => (out.destination.kind === 'input' ? `input:${out.destination.name}` : `step:${out.step}`);

/** A typed address that could be public; the server has the last word. */
function typed(value: string | undefined): URL | null {
  try {
    const url = new URL((value ?? '').trim());
    const host = url.hostname;
    return url.protocol === 'https:' && host.includes('.') && !host.endsWith('.local') ? url : null;
  } catch {
    return null;
  }
}

/** The draft with the addresses the person added put where they belong. */
function withAdded(draft: FlowDraft, added: Record<string, string>): FlowDraft {
  const given = new Map(draft.outbound.flatMap((out) => {
    const url = out.blocked && typed(added[slot(out)]);
    return url ? [[slot(out), { text: added[slot(out)].trim(), host: url.host }] as const] : [];
  }));
  if (!given.size) return draft;
  return {
    ...draft,
    definition: {
      ...draft.definition,
      inputs: draft.definition.inputs?.map((i) => ({ ...i, default: given.get(`input:${i.name}`)?.text ?? i.default })),
      steps: draft.definition.steps.map((s) => ({ ...s, url: given.get(`step:${s.id}`)?.text ?? s.url })),
    },
    outbound: draft.outbound.map((out) => {
      const mine = given.get(slot(out));
      if (!mine) return out;
      return out.destination.kind === 'input'
        ? { ...out, destination: { ...out.destination, default: mine.text } }
        : { ...out, url: mine.text, destination: { kind: 'host' as const, host: mine.host } };
    }),
  };
}

/** The approval list: who it talks to, the address, and what goes with it. */
export function Leaves({ outbound, readable, added = {}, onAdd }: {
  outbound: FlowOutbound[];
  readable: (text: string) => string;
  added?: Record<string, string>;
  onAdd?: (key: string, value: string) => void;
}) {
  return (
    <section className="flex flex-col gap-2 rounded-lg bg-surface p-3" aria-labelledby="flows-out-heading" data-flows-out>
      <h3 id="flows-out-heading" className={HEADING}>{t('agents.flows.out.heading')}</h3>
      {outbound.length === 0 ? (
        <p className="text-sm text-fg-muted" data-flows-out-none>{t('agents.flows.out.none')}</p>
      ) : (
        <ul className="flex flex-col gap-4">
          {outbound.map((out, at) => (
            <li key={out.step} className="flex flex-col gap-1 text-sm" data-flows-out-step={out.step}>
              <p className="font-medium break-words">{toWords(out.method, out, out.url)}</p>
              <p className="break-words text-fg-subtle">{out.name}</p>
              {out.blocked && (
                <div className="flex flex-col gap-1" data-flows-blocked={out.blocked.why}>
                  {/* Once an address is added this is a record, not a warning. */}
                  <p className={typed(added[slot(out)]) ? 'flex text-fg-subtle' : 'flex items-start gap-1.5 text-warning'}>
                    {!typed(added[slot(out)]) && <TriangleAlert className="mt-0.5 size-4 shrink-0" aria-hidden="true" />}
                    <span className="min-w-0 break-words">{t(BLOCKED[out.blocked.why], { address: readable(out.blocked.address) })}</span>
                  </p>
                  {outbound.findIndex((o) => o.blocked && slot(o) === slot(out)) === at && (
                    <label className="flex flex-col gap-1">
                      <span className="text-fg-muted">{t('agents.flows.blocked.add')}</span>
                      <Input type="url" inputMode="url" placeholder="https://" value={added[slot(out)] ?? ''} onChange={(e) => onAdd?.(slot(out), e.target.value)} data-flows-blocked-add={slot(out)} />
                      {added[slot(out)]?.trim() && !typed(added[slot(out)]) && <span className="text-xs text-fg-muted" data-flows-blocked-hint>{t('agents.flows.blocked.https')}</span>}
                    </label>
                  )}
                </div>
              )}
              {out.destination.kind !== 'input' ? (
                out.url && !out.blocked && <code className="block break-all rounded-md bg-field p-2 text-xs" data-flows-out-url>{readable(out.url)}</code>
              ) : out.destination.default && (
                <p className="break-all text-fg-muted">{t('agents.flows.out.askedDefault', { url: out.destination.default })}</p>
              )}
              {out.secret && (
                <p className="flex items-start gap-1.5 text-warning" data-flows-out-secret>
                  <TriangleAlert className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
                  <span className="min-w-0 break-words">{t('agents.flows.out.secret')}</span>
                </p>
              )}
              {out.sends.length > 0 && <p className="break-words text-fg-muted">{t('agents.flows.out.sends', { list: out.sends.map(sentWords).join(', ') })}</p>}
              {out.body && (
                <>
                  <p className="text-fg-muted">{t('agents.flows.out.body')}</p>
                  <pre className="max-h-32 overflow-auto whitespace-pre-wrap break-all rounded-md bg-field p-2 text-xs" data-flows-out-body>{readable(out.body)}</pre>
                </>
              )}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function DryStep({ step }: { step: FlowDryStep }) {
  let body: ReactNode = null;
  if (step.error) body = <p className="break-words text-danger">{step.error}</p>;
  else if (step.state === 'skipped') body = <p className="text-fg-muted">{t('agents.flows.state.skipped')}</p>;
  else if (step.request) body = <p className="break-all text-fg-muted">{t('agents.flows.try.notSent', { method: step.request.method, url: step.request.url })}</p>;
  else if (step.needsWeb) body = <p className="text-fg-muted">{t('agents.flows.try.needsWeb')}</p>;
  else if (step.output) {
    body = (
      <>
        {step.kind === 'notify' && <p className="text-fg-muted">{t('agents.flows.try.note')}</p>}
        <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-md bg-field p-2 text-xs">{step.output}</pre>
      </>
    );
  }
  return (
    <li className="flex flex-col gap-1 text-sm" data-flows-try-step={step.stepId}>
      <p className="font-medium break-words">{step.name}</p>
      {body}
    </li>
  );
}

interface Props {
  onClose: () => void;
  /** Skip the draft and write the definition by hand. */
  onWrite: () => void;
  /** Take the draft to the editor, keeping its timetable. */
  onEdit: (draft: FlowDraft) => void;
  onSaved: (name: string) => void;
}

export function FlowDraftDialog({ onClose, onWrite, onEdit, onSaved }: Props) {
  const [ask, setAsk] = useState('');
  const [draft, setDraft] = useState<FlowDraft | null>(null);
  const [values, setValues] = useState<Record<string, string>>({});
  const [tried, setTried] = useState<FlowDryRun | null>(null);
  const [busy, setBusy] = useState<'' | 'draft' | 'try' | 'save'>('');
  const [error, setError] = useState('');
  const [refused, setRefused] = useState<{ reason: string; said: string } | null>(null);
  /** Addresses the person typed for the ones taken out of the draft. */
  const [added, setAdded] = useState<Record<string, string>>({});
  /** The last save stopped to show something new, further up the card. */
  const [found, setFound] = useState(false);
  const waiting = useRef<AbortController | null>(null);
  // Closing gives up on whatever the model is still writing.
  useEffect(() => () => waiting.current?.abort(), []);
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;

  const work = async (what: 'draft' | 'try' | 'save', job: (signal: AbortSignal) => Promise<void>) => {
    if (busy) return;
    const stop = new AbortController();
    waiting.current = stop;
    setBusy(what);
    setError('');
    setRefused(null);
    setFound(false);
    try {
      await job(stop.signal);
    } catch (err) {
      if (stop.signal.aborted) return;
      if (err instanceof FlowsApiError && err.reason) setRefused({ reason: err.reason, said: err.message });
      else setError(message(err));
    } finally {
      if (!stop.signal.aborted) setBusy('');
    }
  };

  const write = () => work('draft', async (signal) => {
    const next = await draftFlow(ask, zone, signal);
    setValues(Object.fromEntries((next.definition.inputs ?? []).map((i) => [i.name, i.default ?? ''])));
    setTried(null);
    setAdded({});
    setDraft(next);
  });
  const shown = draft ? withAdded(draft, added) : null;
  const waitingFor = draft?.outbound.filter((o) => o.blocked?.required && !typed(added[slot(o)])) ?? [];
  const tryIt = () => work('try', async (signal) => {
    setTried(null);
    const mine = Object.fromEntries(Object.entries(added).filter(([key, v]) => key.startsWith('input:') && typed(v)).map(([key, v]) => [key.slice(6), v.trim()]));
    setTried(await dryRunFlow(shown?.definition, { ...values, ...mine }, zone, signal));
  });
  const save = () => work('save', async () => {
    if (!shown || !draft) return;
    let approved = shown;
    // An added address changes what was drafted: the server checks it before it can be saved.
    if (shown !== draft) {
      approved = await reviewFlow(shown.definition, shown.schedule);
      // Something it found that the card did not say yet is shown first.
      if (approved.outbound.some((o) => o.secret && !shown.outbound.find((s) => s.step === o.step)?.secret)) {
        setDraft({ ...approved, timeDropped: draft.timeDropped });
        setFound(true);
        setAdded({});
        setTried(null);
        return;
      }
    }
    await createFlow(approved);
    onSaved(approved.definition.name);
  });

  const steps = shown?.definition.steps ?? [];
  // An address taken out has its own field above.
  const taken = new Set(draft?.outbound.filter((o) => o.blocked).map(slot));
  const inputs = (shown?.definition.inputs ?? []).filter((i) => !taken.has(`input:${i.name}`));
  const readable = shown ? namer(shown.definition) : (text: string) => text;
  const alert = error && <p role="alert" className="max-h-24 w-full overflow-y-auto text-sm break-words text-danger" data-flows-draft-error>{error}</p>;

  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      {/* A stray click outside would throw away a minute's writing. */}
      <DialogContent className="max-h-dvh overflow-y-auto" data-flows-draft onInteractOutside={(e) => { if (ask.trim()) e.preventDefault(); }}>
        {!draft || !shown ? (
          <form className="flex flex-col gap-4" onSubmit={(e) => { e.preventDefault(); void write(); }}>
            <DialogHeader>
              <DialogTitle>{t('agents.flows.new')}</DialogTitle>
              <DialogDescription>{t('agents.flows.draft.hint')}</DialogDescription>
            </DialogHeader>
            <label className="flex flex-col gap-1 text-sm">
              <span className="text-fg-muted">{t('agents.flows.draft.label')}</span>
              <Textarea
                rows={4}
                maxLength={MAX_ASK}
                className="min-h-24 shrink-0 rounded-md bg-field p-3 text-sm focus-visible:ring-2 focus-visible:ring-brand"
                value={ask}
                readOnly={busy === 'draft'}
                onChange={(e) => { setAsk(e.target.value); setRefused(null); }}
                data-flows-draft-ask
              />
              <span className="text-xs text-fg-subtle">{t('agents.flows.draft.example')}</span>
            </label>
            {refused && <Refused {...refused} />}
            <DialogFooter className={FOOTER}>
              {busy === 'draft' && <p role="status" className="w-full text-sm text-fg-muted" data-flows-draft-busy>{t('agents.flows.draft.busyHint')}</p>}
              {alert}
              <Button type="button" variant="ghost" className="mr-auto" onClick={onWrite} data-flows-draft-write>{t('agents.flows.draft.write')}</Button>
              <Button type="submit" disabled={!!busy || !ask.trim()} data-flows-draft-go>
                {busy === 'draft' ? t('agents.flows.draft.busy') : t('agents.flows.draft.go')}
              </Button>
            </DialogFooter>
          </form>
        ) : (
          <>
            <DialogHeader>
              <DialogTitle>{t('agents.flows.review.title')}</DialogTitle>
              <DialogDescription>{t('agents.flows.review.hint')}</DialogDescription>
            </DialogHeader>
            <div data-flows-review>
              <p className="font-medium break-words">{shown.definition.name}</p>
              {shown.definition.description && <p className="text-sm break-words text-fg-muted">{shown.definition.description}</p>}
            </div>
            <section className="flex flex-col gap-1" aria-labelledby="flows-when-heading">
              <h3 id="flows-when-heading" className={HEADING}>{t('agents.flows.review.when')}</h3>
              <p className="text-sm" data-flows-review-when>
                {shown.schedule ? `${describeCron(shown.schedule.cron)} ${t('agents.flows.when.zone', { zone: shown.schedule.timezone })}` : t('agents.flows.review.manual')}
              </p>
              {shown.timeDropped && <p className="text-sm text-fg-muted" data-flows-review-time-dropped>{t('agents.flows.review.timeDropped')}</p>}
            </section>
            <Leaves outbound={shown.outbound} readable={readable} added={added} onAdd={(key, value) => { setAdded({ ...added, [key]: value }); setTried(null); }} />
            <section className="flex flex-col gap-2" aria-labelledby="flows-steps-heading">
              <h3 id="flows-steps-heading" className={HEADING}>{t('agents.flows.review.steps')}</h3>
              <ol className="flex list-decimal flex-col gap-2 pl-5 text-sm" data-flows-review-steps>
                {steps.map((step) => (
                  <li key={step.id}>
                    <p className="font-medium break-words">{step.name}</p>
                    <p className="line-clamp-3 break-words text-fg-muted">{readable(stepWords(step, shown.outbound.find((o) => o.step === step.id)))}</p>
                    {step.when && (
                      <p className="text-fg-subtle">
                        {t(step.when.is ? 'agents.flows.review.ifTrue' : 'agents.flows.review.ifFalse', { name: steps.find((s) => s.id === step.when?.step)?.name ?? step.when.step })}
                      </p>
                    )}
                  </li>
                ))}
              </ol>
              <Button type="button" variant="ghost" size="sm" className="-ml-3 self-start" disabled={busy === 'save'} onClick={() => onEdit(shown)} data-flows-review-edit>{t('agents.flows.review.edit')}</Button>
            </section>
            {inputs.map((input) => (
              <label key={input.name} className="flex flex-col gap-1 text-sm">
                <span className="text-fg-muted">{input.label || input.name}</span>
                <Input value={values[input.name] ?? ''} onChange={(e) => setValues({ ...values, [input.name]: e.target.value })} data-flows-review-input={input.name} />
              </label>
            ))}
            <div className="flex flex-col gap-2">
              <div>
                <Button type="button" variant="secondary" size="sm" disabled={!!busy || waitingFor.length > 0} onClick={() => void tryIt()} data-flows-try>
                  {busy === 'try' ? t('agents.flows.try.busy') : t('agents.flows.try.go')}
                </Button>
              </div>
              <p className="text-xs text-fg-subtle">{t('agents.flows.try.hint')}</p>
              {tried && (
                <section className="flex flex-col gap-2 rounded-lg bg-surface p-3" aria-labelledby="flows-try-heading" data-flows-try-result>
                  <h3 id="flows-try-heading" className={HEADING}>{t('agents.flows.try.heading')}</h3>
                  <p role="status" className="text-sm">{tried.state === 'succeeded' ? t('agents.flows.try.ok') : t('agents.flows.try.failed')}</p>
                  {tried.error && <p className="text-sm break-words text-danger">{tried.error}</p>}
                  <ul className="flex flex-col gap-2">
                    {tried.steps.map((step) => <DryStep key={step.stepId} step={step} />)}
                  </ul>
                </section>
              )}
            </div>
            <DialogFooter className={FOOTER}>
              {waitingFor.length > 0 && <p className="w-full text-sm text-fg-muted" data-flows-review-waiting>{t('agents.flows.blocked.first')}</p>}
              {found && <p role="alert" className="w-full text-sm break-words text-warning" data-flows-review-found>{t('agents.flows.out.secretAgain')}</p>}
              {alert}
              <Button type="button" variant="ghost" className="mr-auto" disabled={busy === 'save'} onClick={() => { waiting.current?.abort(); setBusy(''); setError(''); setFound(false); setDraft(null); }} data-flows-review-back>{t('agents.flows.back')}</Button>
              <Button type="button" disabled={!!busy || waitingFor.length > 0} onClick={() => void save()} data-flows-review-save>{t('agents.flows.review.save')}</Button>
            </DialogFooter>
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}
