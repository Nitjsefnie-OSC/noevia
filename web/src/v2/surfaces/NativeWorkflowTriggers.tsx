// "When it runs" for one native workflow: a timetable, and a web address another program can call.
import { useState } from 'react';
import { t } from '../i18n';
import { formatDateTime, formatWeekday } from '../i18n/format';
import '../i18n/agents';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { createFlowHook, removeFlowHook, setFlowSchedule, type Flow } from '../data/flows-api';

export type FlowPreset = 'off' | 'hourly' | 'daily' | 'weekly' | 'custom';
export interface FlowTiming { preset: FlowPreset; minute: string; time: string; day: string; cron: string }

const PRESETS: { id: FlowPreset; label: () => string }[] = [
  { id: 'off', label: () => t('agents.flows.when.off') },
  { id: 'hourly', label: () => t('agents.flows.when.hourly') },
  { id: 'daily', label: () => t('agents.flows.when.daily') },
  { id: 'weekly', label: () => t('agents.flows.when.weekly') },
  { id: 'custom', label: () => t('agents.flows.when.custom') },
];

export const SELECT = 'h-9 phone:min-h-touch rounded-md bg-field px-3 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring';
const two = (n: string) => n.padStart(2, '0');

export function defaultFlowTiming(preset: FlowPreset = 'daily'): FlowTiming {
  return { preset, minute: '0', time: '08:00', day: '1', cron: '0 8 * * *' };
}

/** A stored rule as the form shows it. Anything the simple choices cannot say stays a custom rule. */
function readCron(cron: string | null): FlowTiming {
  const base: FlowTiming = { preset: 'off', minute: '0', time: '08:00', day: '1', cron: cron ?? '0 8 * * *' };
  if (!cron) return base;
  const [minute = '', hour = '', date, month, day = '', extra] = cron.trim().split(/\s+/);
  const plain = (v: string, max: number) => /^\d{1,2}$/.test(v) && Number(v) <= max;
  if (extra !== undefined || date !== '*' || month !== '*' || !plain(minute, 59)) return { ...base, preset: 'custom' };
  if (hour === '*' && day === '*') return { ...base, preset: 'hourly', minute };
  if (!plain(hour, 23)) return { ...base, preset: 'custom' };
  const time = `${two(hour)}:${two(minute)}`;
  if (day === '*') return { ...base, preset: 'daily', time };
  if (plain(day, 7)) return { ...base, preset: 'weekly', time, day: String(Number(day) % 7) };
  return { ...base, preset: 'custom' };
}

/** The rule to save; `null` turns the timetable off. The server checks it. */
export function writeCron(x: FlowTiming): string | null {
  const [hour = '0', minute = '0'] = x.time.split(':');
  const at = `${Number(minute)} ${Number(hour)}`;
  if (x.preset === 'hourly') return `${Number(x.minute)} * * * *`;
  if (x.preset === 'daily') return `${at} * * *`;
  if (x.preset === 'weekly') return `${at} * * ${x.day}`;
  if (x.preset === 'custom') return x.cron.trim();
  return null;
}

/** 2023-01-01 was a Sunday, day 0 of a cron week. */
const weekday = (day: number) => formatWeekday(new Date(2023, 0, 1 + day, 12));

/** A rule in words, for reading rather than editing. */
export function describeCron(cron: string): string {
  const x = readCron(cron);
  if (x.preset === 'hourly') return t('agents.flows.review.hourly', { minute: two(x.minute) });
  if (x.preset === 'daily') return t('agents.flows.review.daily', { time: x.time });
  if (x.preset === 'weekly') return t('agents.flows.review.weekly', { day: weekday(Number(x.day)), time: x.time });
  const [minute = '', hour = '', date, month, day] = cron.trim().split(/\s+/);
  if (date === '*' && month === '*' && day === '1-5' && /^\d{1,2}$/.test(minute) && /^\d{1,2}$/.test(hour)) {
    return t('agents.flows.review.weekdays', { time: `${two(hour)}:${two(minute)}` });
  }
  return t('agents.flows.review.custom', { cron });
}

/** Reusable timetable controls shared between FlowTriggers and starter template scheduling. */
export function FlowScheduleFields({
  timing,
  zone,
  onChange,
  showSummary = false,
}: {
  timing: FlowTiming;
  zone: string;
  onChange: (next: Partial<FlowTiming>) => void;
  showSummary?: boolean;
}) {
  const cron = writeCron(timing);
  const sideBySide = timing.preset === 'daily' || timing.preset === 'hourly';
  return (
    <>
      <div className={sideBySide ? 'grid grid-cols-2 gap-2.5' : 'flex flex-col gap-3'}>
        <label className="flex min-w-0 flex-col gap-1 text-sm">
          <span className="text-fg-muted">{t('agents.flows.when.schedule')}</span>
          <select className={SELECT} value={timing.preset} onChange={(e) => onChange({ preset: e.target.value as FlowPreset })} data-flows-preset>
            {PRESETS.map((p) => <option key={p.id} value={p.id}>{p.label()}</option>)}
          </select>
        </label>
        {timing.preset === 'hourly' && (
          <label className="flex min-w-0 flex-col gap-1 text-sm">
            <span className="text-fg-muted truncate">{t('agents.flows.when.minute')}</span>
            <Input className="h-9 phone:min-h-touch" type="number" min={0} max={59} required value={timing.minute} onChange={(e) => onChange({ minute: e.target.value })} data-flows-minute />
          </label>
        )}
        {timing.preset === 'daily' && (
          <label className="flex min-w-0 flex-col gap-1 text-sm">
            <span className="text-fg-muted">{t('agents.flows.when.time')}</span>
            <Input className="h-9 phone:min-h-touch" type="time" required value={timing.time} onChange={(e) => onChange({ time: e.target.value })} data-flows-time />
          </label>
        )}
        {timing.preset === 'weekly' && (
          <div className="grid grid-cols-2 gap-2.5">
            <label className="flex min-w-0 flex-col gap-1 text-sm">
              <span className="text-fg-muted">{t('agents.flows.when.day')}</span>
              <select className={SELECT} value={timing.day} onChange={(e) => onChange({ day: e.target.value })} data-flows-day>
                {[1, 2, 3, 4, 5, 6, 0].map((d) => <option key={d} value={String(d)}>{weekday(d)}</option>)}
              </select>
            </label>
            <label className="flex min-w-0 flex-col gap-1 text-sm">
              <span className="text-fg-muted">{t('agents.flows.when.time')}</span>
              <Input className="h-9 phone:min-h-touch" type="time" required value={timing.time} onChange={(e) => onChange({ time: e.target.value })} data-flows-time />
            </label>
          </div>
        )}
        {timing.preset === 'custom' && (
          <label className="flex min-w-0 flex-col gap-1 text-sm">
            <span className="text-fg-muted">{t('agents.flows.when.cron')}</span>
            <Input className="h-9 phone:min-h-touch font-mono" spellCheck={false} required value={timing.cron} onChange={(e) => onChange({ cron: e.target.value })} data-flows-cron />
            <span className="text-xs text-fg-subtle">{t('agents.flows.when.cronHint')}</span>
          </label>
        )}
      </div>
      {showSummary ? (
        <div className="flex flex-wrap items-baseline justify-between gap-x-2 gap-y-0.5 rounded-md bg-field px-3 py-2 text-xs">
          <span className="text-fg-muted" data-flows-schedule-summary>
            {cron ? describeCron(cron) : t('agents.flows.review.manual')}
          </span>
          {timing.preset !== 'off' && (
            <span className="text-fg-subtle">{t('agents.flows.when.zone', { zone })}</span>
          )}
        </div>
      ) : (
        timing.preset !== 'off' && <p className="text-xs text-fg-subtle">{t('agents.flows.when.zone', { zone })}</p>
      )}
    </>
  );
}

const sentence = (err: unknown) => (err instanceof Error && err.message ? err.message : t('agents.workflows.error.generic'));

export function FlowTriggers({ flow, onClose, onChanged }: { flow: Flow; onClose: () => void; onChanged: () => void }) {
  const [timing, setTiming] = useState(() => readCron(flow.schedule?.cron ?? null));
  // A saved timetable keeps its own zone; a new one uses this browser's.
  const zone = flow.schedule?.timezone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [saved, setSaved] = useState(false);
  const [made, setMade] = useState<{ url: string; secret: string } | null>(null);
  const change = (next: Partial<FlowTiming>) => {
    setSaved(false);
    setTiming((prev) => ({ ...prev, ...next }));
  };

  const act = async (work: () => Promise<void>) => {
    setBusy(true);
    setError('');
    try {
      await work();
      onChanged();
    } catch (err) {
      setError(sentence(err));
    } finally {
      setBusy(false);
    }
  };

  const saveSchedule = () => act(async () => {
    await setFlowSchedule(flow.id, writeCron(timing), zone);
    setSaved(true);
  });
  const createHook = () => act(async () => {
    const hook = await createFlowHook(flow.id);
    setMade({ url: `${window.location.origin}${hook.path}`, secret: hook.secret });
  });
  const removeHook = () => act(async () => {
    await removeFlowHook(flow.id);
    setMade(null);
  });

  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent data-flows-when={flow.id}>
        <DialogHeader>
          <DialogTitle>{t('agents.flows.when.title', { name: flow.name })}</DialogTitle>
          <DialogDescription>{t('agents.flows.when.hint')}</DialogDescription>
        </DialogHeader>

        <form className="flex flex-col gap-3" onSubmit={(e) => { e.preventDefault(); void saveSchedule(); }}>
          <FlowScheduleFields timing={timing} zone={zone} onChange={change} />
          {flow.schedule?.nextRunAt && flow.enabled && (
            <p className="text-sm" data-flows-next>{t('agents.flows.next', { when: formatDateTime(flow.schedule.nextRunAt) })}</p>
          )}
          <div className="flex items-center gap-2">
            <Button type="submit" size="sm" disabled={busy} data-flows-schedule-save>{t('agents.flows.save')}</Button>
            {saved && <span role="status" className="text-sm text-fg-muted" data-flows-saved>{t('agents.flows.when.saved')}</span>}
          </div>
        </form>

        <section className="flex flex-col gap-2 border-t border-border pt-3" aria-labelledby="flows-hook-heading">
          <h3 id="flows-hook-heading" className="text-sm font-medium">{t('agents.flows.hook.heading')}</h3>
          <p className="text-sm text-fg-muted">{flow.hasHook ? t('agents.flows.hook.set') : t('agents.flows.hook.none')}</p>
          {flow.inputs.length > 0 && <p className="text-sm text-warning" data-flows-hook-inputs>{t('agents.flows.hook.inputs')}</p>}
          {made && (
            <dl className="flex flex-col gap-1 text-sm" data-flows-hook-made>
              <dt className="text-fg-muted">{t('agents.flows.hook.address')}</dt>
              <dd><code className="block break-all rounded-md bg-field p-2 text-xs select-all" data-flows-hook-url>{made.url}</code></dd>
              <dt className="text-fg-muted">{t('agents.flows.hook.header')}</dt>
              <dd><code className="block break-all rounded-md bg-field p-2 text-xs select-all" data-flows-hook-secret>{`Authorization: Bearer ${made.secret}`}</code></dd>
              <dd className="text-warning">{t('agents.flows.hook.once')}</dd>
            </dl>
          )}
          <div className="flex flex-wrap gap-2">
            <Button type="button" size="sm" variant="secondary" disabled={busy} onClick={() => void createHook()} data-flows-hook-create>
              {flow.hasHook ? t('agents.flows.hook.replace') : t('agents.flows.hook.create')}
            </Button>
            {flow.hasHook && (
              <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => void removeHook()} data-flows-hook-remove>{t('agents.flows.hook.remove')}</Button>
            )}
          </div>
        </section>

        {error && <p role="alert" className="text-sm text-danger" data-flows-when-error>{error}</p>}
        <DialogFooter>
          <Button variant="ghost" onClick={onClose} data-flows-when-close>{t('agents.flows.close')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
