import { Progress } from '../components/ui/progress';
import type { ModelActivity, SlotReading } from '../data/engine-devices-parse';
import { cn } from '../lib/utils';
import { useT } from '../i18n';
import { formatPct, formatShort } from '../i18n/format';
import '../i18n/engine';

// The slots of one loaded model: how much context each one holds and how many of its drafted tokens it kept. The engine reports both, so nothing here is an estimate; a figure it
// did not give is "Not measured", never 0. Without a slots list (an older server, or a member's page) nothing is drawn.

function SlotRow({ slot }: { slot: SlotReading }) {
  const t = useT();
  const name = t('engine.slots.name', { n: String(slot.id + 1) });
  const { used, size, accepted, drafted } = slot;
  const context = used == null ? t('engine.live.notMeasured') : size == null ? formatShort(used) : t('engine.slots.of', { used: formatShort(used), size: formatShort(size) });
  const rate = accepted != null && drafted ? (accepted / drafted) * 100 : null;
  return (
    <li data-slot-id={slot.id} data-working={slot.working ? 'true' : undefined} className="flex min-w-0 flex-col gap-1">
      <span className="flex items-baseline justify-between gap-3">
        <span className="font-medium text-fg">{name}</span>
        <span className={cn(slot.working ? 'font-medium text-fg' : 'text-fg-muted')}>{slot.working == null ? t('engine.live.notMeasured') : t(slot.working ? 'engine.now.busy' : 'engine.now.idle')}</span>
      </span>
      {used != null && size != null && size > 0 && <Progress value={(used / size) * 100} aria-label={`${name}: ${t('engine.slots.context')}`} aria-valuetext={context} />}
      <dl className="flex flex-col gap-0.5 text-fg-muted">
        <div className="flex items-baseline justify-between gap-3">
          <dt>{t('engine.slots.context')}</dt>
          <dd data-slot-context className="text-right tabular-nums text-fg">{context}</dd>
        </div>
        <div className="flex items-baseline justify-between gap-3">
          <dt title={t('engine.slots.draftsTip')}>{t('engine.slots.drafts')}</dt>
          <dd data-slot-drafts className="text-right tabular-nums text-fg">
          {rate != null ? <>{formatPct(rate)} <span className="text-fg-muted">· {t.plural('engine.slots.replies', slot.replies ?? 0)}</span></>
            : <span className="text-fg-muted">{slot.replies === 0 ? t('engine.slots.noDrafts') : t('engine.live.notMeasured')}</span>}
          </dd>
        </div>
      </dl>
    </li>
  );
}

export function EngineSlots({ activity, className }: { activity: Pick<ModelActivity, 'model' | 'slots' | 'sharedContext'>; className?: string }) {
  const t = useT();
  const { slots, sharedContext, model } = activity;
  if (!slots?.length) return null;
  const size = sharedContext && slots.length > 1 ? slots.find((s) => s.size != null)?.size : null;
  const growing = slots.some((s) => s.working);
  return (
    <div data-engine-slots={model} className={cn('flex min-w-0 flex-col gap-2 text-xs', className)}>
      <ul aria-label={t('engine.slots.aria', { model })} className="flex flex-col gap-3">
        {slots.map((s) => <SlotRow key={s.id} slot={s} />)}
      </ul>
      {(size != null || growing) && (
        <p className="text-fg-muted">
          {size != null && <span data-slots-shared>{t('engine.slots.shared', { size: formatShort(size) })}</span>}{' '}
          {growing && <span data-slots-growing>{t('engine.slots.growing')}</span>}
        </p>
      )}
    </div>
  );
}
