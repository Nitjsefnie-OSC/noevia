import { useState } from 'react';
import { ChevronRight } from 'lucide-react';
import type { RoutingDecision } from '../../shared/types';
import { cn } from '../lib/utils';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from './ui/collapsible';
import { routeFacts } from '../lib/route-why';
import '../i18n/chat';
import { useT } from '../i18n';

/** `noteShownBelow`: the caller already shows the replaced-role sentence (RouteFallbackNote) under this same reply, so the panel leaves it out rather than say it twice.
 *  C8: a quiet "Why Smart?" under a reply Auto routed; opening it says what happened and shows the scores behind it. */
export function RouteWhy({ decision, noteShownBelow = false }: { decision: RoutingDecision | undefined; noteShownBelow?: boolean }) {
  const t = useT();
  const facts = routeFacts(decision);
  const [open, setOpen] = useState(false);
  if (!facts) return null;
  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      <CollapsibleTrigger className="group/why flex min-h-8 phone:min-h-touch items-center gap-1 text-xs text-fg-subtle hover:text-fg-muted">
        <ChevronRight className="size-3.5 transition-transform duration-fast group-data-[state=open]/why:rotate-90" />
        {facts.label}
      </CollapsibleTrigger>
      <CollapsibleContent className="mt-1 flex min-w-0 flex-col gap-2 border-l border-border pl-3 text-sm text-fg-muted">
        <p>{facts.summary}{facts.took ? ` ${t('chat.why.took', { time: facts.took })}` : ''}</p>
        {facts.lean && <p>{facts.lean}</p>}
        {!noteShownBelow && facts.fallbacks.length > 0 && (
          <ul aria-label={t('chat.route.fallback.label')} className="flex flex-col gap-1">
            {facts.fallbacks.map((s, i) => <li key={i} className="break-words">{s}</li>)}
          </ul>
        )}
        {facts.options.length > 0 && (
          <ul aria-label={t('chat.why.scored')} className="flex flex-col gap-1">
            {facts.options.map((o) => (
              <li key={o.id} className={cn('flex min-w-0 items-baseline gap-2', o.chosen && 'text-fg')}>
                <span className="shrink-0 font-medium">{o.name}{o.chosen ? ` ${t('chat.why.used')}` : ''}</span>
                <span className="min-w-0 flex-1 truncate text-xs text-fg-subtle">{t('chat.why.for', { what: o.for })}</span>
                <span className="shrink-0 tabular-nums">{o.score}</span>
              </li>
            ))}
          </ul>
        )}
        {facts.note && <p className="text-xs text-fg-subtle">{facts.note}</p>}
      </CollapsibleContent>
    </Collapsible>
  );
}
