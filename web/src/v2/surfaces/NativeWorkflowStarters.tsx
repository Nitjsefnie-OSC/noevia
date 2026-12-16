// The list of ready-made workflows. Adding one saves an ordinary workflow the person owns.
import { useState } from 'react';
import { t } from '../i18n';
import '../i18n/agents';
import { Button } from '../components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { createFlow } from '../data/flows-api';
import { flowStarters, type FlowStarter } from '../data/flow-starters';
import { message } from './native-workflow-error';

export function FlowStarters({ existing, onClose, onAdded }: { existing: string[]; onClose: () => void; onAdded: (name: string) => void }) {
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState('');

  const add = async (starter: FlowStarter) => {
    setAdding(true);
    setError('');
    try {
      await createFlow(starter.definition);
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
        <ul className="list">
          {flowStarters().map((starter) => (
            <li key={starter.id} data-flow-starter={starter.id}>
              <div className="lrow">
                <div className="min-w-0 flex-1">
                  <p className="t font-medium break-words">{starter.definition.name}</p>
                  <p className="m">{starter.definition.description}</p>
                  {existing.includes(starter.definition.name) && <p className="m" data-flow-starter-have>{t('agents.flows.starter.have')}</p>}
                </div>
                <Button size="sm" variant="secondary" disabled={adding} aria-label={t('agents.flows.starter.addAria', { name: starter.definition.name })} onClick={() => void add(starter)} data-flow-starter-add={starter.id}>
                  {t('agents.flows.starter.add')}
                </Button>
              </div>
            </li>
          ))}
        </ul>
        {error && <p role="alert" className="text-sm text-danger" data-flows-starter-error>{error}</p>}
        <DialogFooter>
          <Button variant="ghost" onClick={onClose}>{t('agents.flows.cancel')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
