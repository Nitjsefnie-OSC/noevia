// The one line under an account's name that says what it gives, and on a press the models by name and what it cannot do here.
import { useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { useT } from '../i18n';
import '../i18n/chat';
import '../i18n/engine';
import { cliName, cliProgram } from '../lib/model-pick';
import { givesLine, reasonWords, type SignInGives as Gives } from '../lib/sign-in-gives';
import { cn } from '../lib/utils';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from './ui/collapsible';

export function SignInGives({ gives, account, rowId }: { gives: Gives; account: string; rowId: string }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const line = givesLine(t, gives);
  const how = gives.chat === 'any' ? t('ai.cli.useInAnyChat', { account }) : gives.chat === 'project' ? t('ai.cli.useInProject', { account }) : '';
  const notCode = gives.code === 'no' ? [t('ai.cli.gives.notCode'), reasonWords(t, gives.codeReason)].filter(Boolean).join(' ') : '';
  const novie = gives.novie === null ? '' : t(gives.novie ? 'ai.cli.gives.novieYes' : 'ai.cli.gives.novieNo');
  if (gives.verdict !== 'gives') return <p data-cli-gives={gives.verdict} aria-live="polite" className="max-w-prose text-sm text-fg-muted">{line}</p>;
  return (
    <Collapsible open={open} onOpenChange={setOpen} data-cli-gives="gives" className="flex min-w-0 flex-col">
      <CollapsibleTrigger className="-ml-1 flex min-w-0 items-center gap-1 self-start rounded-md px-1 text-left text-sm text-fg-muted hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand max-md:min-h-touch">
        <span data-cli-gives-line="">{line}</span>
        <ChevronRight aria-hidden strokeWidth={1.75} className={cn('size-3.5 shrink-0 transition-transform duration-fast', open && 'rotate-90')} />
      </CollapsibleTrigger>
      <CollapsibleContent className="flex flex-col gap-1.5 pt-1 text-xs text-fg-muted">
        {/* The same lines as in the picker: the standard model first, then what the program itself lists. */}
        {gives.models && <p className="text-sm text-fg">{t('chat.model.standard', { name: cliName(rowId) ?? account })}</p>}
        {gives.models && <p data-cli-models-head="" className="max-w-prose">{t('chat.model.programModels', { program: cliProgram(rowId) ?? account })}</p>}
        {gives.models && (
          <ul data-cli-models="" className="flex flex-col gap-0.5 text-sm text-fg">
            {gives.models.map((m) => <li key={m.id} className="min-w-0 break-words">{m.name}</li>)}
          </ul>
        )}
        {[how, notCode, novie].filter(Boolean).map((s) => <p key={s} className="max-w-prose">{s}</p>)}
      </CollapsibleContent>
    </Collapsible>
  );
}
