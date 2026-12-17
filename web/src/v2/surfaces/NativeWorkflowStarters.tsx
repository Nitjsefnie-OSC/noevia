// The list of ready-made workflows. Adding one saves an ordinary workflow the person owns.
import { useEffect, useRef, useState } from 'react';
import { Check } from 'lucide-react';
import { t } from '../i18n';
import '../i18n/agents';
import { Button } from '../components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { createFlow, reviewFlow } from '../data/flows-api';
import { flowStarters, type FlowStarter } from '../data/flow-starters';
import { message } from './native-workflow-error';

export function FlowStarters({ existing, onClose, onAdded }: { existing: string[]; onClose: () => void; onAdded: (name: string) => void }) {
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState('');
  const errorRef = useRef<HTMLParagraphElement>(null);
  // On a short screen the row that was tapped can be far below the message.
  useEffect(() => { errorRef.current?.scrollIntoView?.({ block: 'nearest' }); }, [error]);

  const add = async (starter: FlowStarter) => {
    setAdding(true);
    setError('');
    try {
      // Our own definitions: their addresses are inputs the person gives when running.
      await createFlow(await reviewFlow(starter.definition));
      onAdded(starter.definition.name);
    } catch (err) {
      setError(message(err));
      setAdding(false);
    }
  };

  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent className="max-h-dvh overflow-y-auto" data-flows-starters>
        <DialogHeader>
          <DialogTitle>{t('agents.flows.starter.title')}</DialogTitle>
          <DialogDescription>{t('agents.flows.starter.hint')}</DialogDescription>
        </DialogHeader>
        {error && <p ref={errorRef} role="alert" className="text-sm text-danger" data-flows-starter-error>{error}</p>}
        {/* shrink-0: on a short screen the whole dialog scrolls, not a two-row slot inside it. */}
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
                  <Button size="sm" variant={have ? 'ghost' : 'secondary'} disabled={adding} aria-label={t('agents.flows.starter.addAria', { name: starter.definition.name })} onClick={() => void add(starter)} data-flow-starter-add={starter.id}>
                    {t('agents.flows.starter.add')}
                  </Button>
                </div>
              </li>
            );
          })}
        </ul>
      </DialogContent>
    </Dialog>
  );
}
