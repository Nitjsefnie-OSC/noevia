// The list of ready-made workflows. Adding one asks when it should run, then saves an ordinary workflow the person owns.
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { Check } from 'lucide-react';
import { t } from '../i18n';
import '../i18n/agents';
import { Button } from '../components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { createFlow, reviewFlow, type FlowTimetable } from '../data/flows-api';
import { flowStarters, type FlowStarter } from '../data/flow-starters';
import { defaultFlowTiming, FlowScheduleFields, writeCron, type FlowPreset, type FlowTiming } from './NativeWorkflowTriggers';
import { message } from './native-workflow-error';

function localTimeZone(): string {
  try {
    const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
    if (typeof tz === 'string' && tz.trim()) return tz;
  } catch { /* fall through */ }
  return 'UTC';
}

function StarterScheduleForm({
  starter,
  defaultPreset = 'daily',
  onBack,
  onCancel,
  onAdded,
}: {
  starter: FlowStarter;
  defaultPreset?: FlowPreset;
  onBack?: () => void;
  onCancel: () => void;
  onAdded: (name: string, cron: string | null) => void;
}) {
  const [timing, setTiming] = useState<FlowTiming>(() => defaultFlowTiming(defaultPreset));
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState('');
  const errorRef = useRef<HTMLParagraphElement>(null);
  const zone = localTimeZone();

  useEffect(() => { errorRef.current?.scrollIntoView?.({ block: 'nearest' }); }, [error]);

  const change = (next: Partial<FlowTiming>) => {
    setError('');
    setTiming((prev) => ({ ...prev, ...next }));
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (adding) return;
    const cron = writeCron(timing);
    if (timing.preset === 'custom' && !cron) {
      setError(t('agents.flows.starter.cronRequired'));
      return;
    }
    const schedule: FlowTimetable | null = cron ? { cron, timezone: zone } : null;
    setAdding(true);
    setError('');
    try {
      // Our own definitions: their addresses are inputs the person gives when running.
      await createFlow(await reviewFlow(starter.definition, schedule));
      onAdded(starter.definition.name, cron);
    } catch (err) {
      setError(message(err));
      setAdding(false);
    }
  };

  return (
    <form className="flex flex-col gap-3" onSubmit={(e) => void submit(e)} data-flow-starter-schedule={starter.id}>
      <FlowScheduleFields timing={timing} zone={zone} onChange={change} showSummary />
      {error && <p ref={errorRef} role="alert" className="text-sm text-danger" data-flows-starter-error>{error}</p>}
      <DialogFooter className="flex-wrap gap-2">
        {onBack && (
          <Button type="button" variant="ghost" className="mr-auto" disabled={adding} onClick={onBack} data-flows-starter-back>
            {t('agents.flows.back')}
          </Button>
        )}
        <Button type="button" variant="ghost" disabled={adding} onClick={onCancel} data-flows-starter-cancel>
          {t('agents.flows.cancel')}
        </Button>
        <Button type="submit" disabled={adding} data-flows-starter-confirm>
          {t('agents.flows.starter.scheduleConfirm')}
        </Button>
      </DialogFooter>
    </form>
  );
}

/** Standalone schedule prompt for adding one ready-made template (e.g. from the Tasks panel Scheduled tab). */
export function FlowStarterScheduleDialog({
  starter,
  defaultPreset = 'daily',
  onClose,
  onAdded,
}: {
  starter: FlowStarter;
  defaultPreset?: FlowPreset;
  onClose: () => void;
  onAdded: (name: string, cron: string | null) => void;
}) {
  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent data-flows-starter-dialog="">
        <DialogHeader>
          <DialogTitle>{t('agents.flows.starter.scheduleTitle', { name: starter.definition.name })}</DialogTitle>
          <DialogDescription>{starter.definition.description}</DialogDescription>
        </DialogHeader>
        <StarterScheduleForm
          starter={starter}
          defaultPreset={defaultPreset}
          onCancel={onClose}
          onAdded={onAdded}
        />
      </DialogContent>
    </Dialog>
  );
}

export function FlowStarters({
  existing,
  defaultPreset = 'daily',
  onClose,
  onAdded,
}: {
  existing: string[];
  defaultPreset?: FlowPreset;
  onClose: () => void;
  onAdded: (name: string, cron: string | null) => void;
}) {
  const [picked, setPicked] = useState<FlowStarter | null>(null);

  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent data-flows-starters>
        <DialogHeader>
          <DialogTitle>
            {picked
              ? t('agents.flows.starter.scheduleTitle', { name: picked.definition.name })
              : t('agents.flows.starter.title')}
          </DialogTitle>
          <DialogDescription>
            {picked ? picked.definition.description : t('agents.flows.starter.hint')}
          </DialogDescription>
        </DialogHeader>
        {picked ? (
          <StarterScheduleForm
            key={picked.id}
            starter={picked}
            defaultPreset={defaultPreset}
            onBack={() => setPicked(null)}
            onCancel={onClose}
            onAdded={onAdded}
          />
        ) : (
          /* shrink-0: on a short screen the whole dialog scrolls, not a two-row slot inside it. */
          <ul className="list shrink-0">
            {flowStarters().map((starter) => {
              const have = existing.includes(starter.definition.name);
              return (
                <li key={starter.id} data-flow-starter={starter.id}>
                  <div className="lrow">
                    <div className="min-w-0 flex-1">
                      <p className="t font-medium break-words">
                        {starter.definition.name}
                        {have && (
                          <span className="ml-2 inline-flex items-center gap-1 align-middle text-xs font-normal text-fg-subtle" data-flow-starter-have>
                            <Check aria-hidden="true" className="size-3.5" />{t('agents.flows.starter.have')}
                          </span>
                        )}
                      </p>
                      <p className="m">{starter.definition.description}</p>
                    </div>
                    <Button
                      size="sm"
                      variant={have ? 'ghost' : 'secondary'}
                      aria-label={t('agents.flows.starter.addAria', { name: starter.definition.name })}
                      onClick={() => setPicked(starter)}
                      data-flow-starter-add={starter.id}
                    >
                      {t('agents.flows.starter.add')}
                    </Button>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </DialogContent>
    </Dialog>
  );
}
