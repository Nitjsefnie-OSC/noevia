import { useMemo } from 'react';
import { Link2, MessageCircle } from 'lucide-react';
import { Button } from './ui/button';
import { Popover, PopoverContent, PopoverTrigger } from './ui/popover';
import { backlinks, outgoingLinks } from '../../shared/chat-organise';
import type { ChatRow } from '../data/workspace';
import '../i18n/chat';
import { useT } from '../i18n';

/** The Rail listens for this and filters the chat list by the tag (classic's own event name, so a tag chosen here and in classic act alike). */
export const FILTER_TAG_EVENT = 'noevia:filter-tag';

const GRAPH_CAP = 6;
const trimLabel = (s: string, max = 14) => (s.length > max ? `${s.slice(0, max - 1)}…` : s);

function ChatLinksGraph({ chat, linkedFrom, linksTo, onOpen }: { chat: ChatRow; linkedFrom: readonly ChatRow[]; linksTo: readonly ChatRow[]; onOpen: (id: string) => void }) {
  const t = useT();
  const left = linkedFrom.slice(0, GRAPH_CAP);
  const right = linksTo.slice(0, GRAPH_CAP);
  const rows = Math.max(left.length, right.length, 1);
  const w = 288;
  const h = Math.max(88, rows * 28 + 20);
  const cx = w / 2;
  const cy = h / 2;
  const placeY = (idx: number, len: number) => (len <= 1 ? cy : 18 + (idx * (h - 36)) / (len - 1));
  const titleOf = (c: ChatRow) => c.title || t('chat.links.untitled');

  return (
    <section aria-label={t('chat.links.graph')} className="flex flex-col gap-1">
      <h2 className="px-2 text-xs font-medium text-fg-subtle">{t('chat.links.graph')}</h2>
      <svg
        data-chat-links-graph
        viewBox={`0 0 ${w} ${h}`}
        role="group"
        aria-label={t('chat.links.graphAria')}
        className="w-full rounded-md bg-field/60 text-fg"
      >
        {left.map((c, i) => {
          const y = placeY(i, left.length);
          return <line key={`in-${c.id}`} x1={62} y1={y} x2={cx - 10} y2={cy} className="stroke-border" strokeWidth={1.5} />;
        })}
        {right.map((c, i) => {
          const y = placeY(i, right.length);
          return <line key={`out-${c.id}`} x1={cx + 10} y1={cy} x2={w - 62} y2={y} className="stroke-border" strokeWidth={1.5} />;
        })}
        <g>
          <circle cx={cx} cy={cy} r={8} className="fill-brand" />
          <title>{titleOf(chat)}</title>
          <text x={cx} y={cy + 20} textAnchor="middle" fontSize={10} className="fill-fg font-medium">
            {trimLabel(titleOf(chat), 16)}
          </text>
        </g>
        {left.map((c, i) => {
          const y = placeY(i, left.length);
          const label = titleOf(c);
          return (
            <g
              key={`in-node-${c.id}`}
              role="button"
              tabIndex={0}
              data-graph-node={c.id}
              aria-label={label}
              onClick={() => onOpen(c.id)}
              onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); onOpen(c.id); } }}
              className="cursor-pointer outline-none focus-visible:[&>circle]:stroke-fg focus-visible:[&>circle]:[stroke-width:3]"
            >
              <title>{label}</title>
              <circle cx={56} cy={y} r={5} className="fill-surface stroke-brand" strokeWidth={1.5} />
              <text x={48} y={y + 3} textAnchor="end" fontSize={9} className="fill-fg-muted">
                {trimLabel(label, 10)}
              </text>
            </g>
          );
        })}
        {right.map((c, i) => {
          const y = placeY(i, right.length);
          const label = titleOf(c);
          return (
            <g
              key={`out-node-${c.id}`}
              role="button"
              tabIndex={0}
              data-graph-node={c.id}
              aria-label={label}
              onClick={() => onOpen(c.id)}
              onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); onOpen(c.id); } }}
              className="cursor-pointer outline-none focus-visible:[&>circle]:stroke-fg focus-visible:[&>circle]:[stroke-width:3]"
            >
              <title>{label}</title>
              <circle cx={w - 56} cy={y} r={5} className="fill-surface stroke-brand" strokeWidth={1.5} />
              <text x={w - 48} y={y + 3} textAnchor="start" fontSize={9} className="fill-fg-muted">
                {trimLabel(label, 10)}
              </text>
            </g>
          );
        })}
      </svg>
    </section>
  );
}

/** C18: which chats link to this one ("Linked from") and which it links to, and its tags (a tag filters the chat list). Computed from the
 *  person's own chat lists, so nothing is fetched and no other account's chats can appear. */
export function ChatLinks({ chat, chats, onOpen }: { chat: ChatRow; chats: readonly ChatRow[]; onOpen: (id: string) => void }) {
  const t = useT();
  const linkedFrom = useMemo(() => backlinks(chat.id, chats), [chat.id, chats]);
  const linksTo = useMemo(() => outgoingLinks(chat, chats), [chat, chats]);
  const tags = chat.frame?.tags ?? [];
  const hasLinks = linkedFrom.length > 0 || linksTo.length > 0;
  const linksLabel = linkedFrom.length ? t.plural('chat.links.ariaCount', linkedFrom.length) : t('chat.links.ariaNone');
  const list = (items: ChatRow[]) => (
    <ul className="flex flex-col gap-0.5">
      {items.map((c) => (
        <li key={c.id}>
          <button type="button" onClick={() => onOpen(c.id)} title={c.title} className="flex h-8 w-full min-w-0 items-center gap-2 rounded-md px-2 text-left text-sm hover:bg-hover">
            <MessageCircle className="size-3.5 shrink-0 text-fg-subtle" strokeWidth={1.75} />
            <span className="min-w-0 flex-1 truncate">{c.title || t('chat.links.untitled')}</span>
          </button>
        </li>
      ))}
    </ul>
  );
  return (
    <Popover>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="sm" data-chat-links-trigger aria-label={linksLabel} title={linksLabel}>
          <Link2 />
          <span className="hidden sm:inline">{t('chat.links.button')}</span>
          {linkedFrom.length > 0 && <span className="tabular-nums text-xs text-fg-subtle">{linkedFrom.length}</span>}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-80 max-w-(--radix-popover-content-available-width) text-sm">
        <div className="flex flex-col gap-3">
          {hasLinks && <ChatLinksGraph chat={chat} linkedFrom={linkedFrom} linksTo={linksTo} onOpen={onOpen} />}
          <section aria-label={t('chat.links.linkedFrom')} className="flex flex-col gap-1">
            <h2 className="px-2 text-xs font-medium text-fg-subtle">{t('chat.links.linkedFrom')}</h2>
            {linkedFrom.length ? list(linkedFrom) : <p className="px-2 text-xs text-fg-muted">{t('chat.links.noneLinked')}</p>}
          </section>
          {linksTo.length > 0 && (
            <section aria-label={t('chat.links.linksTo')} className="flex flex-col gap-1">
              <h2 className="px-2 text-xs font-medium text-fg-subtle">{t('chat.links.linksTo')}</h2>
              {list(linksTo)}
            </section>
          )}
          {tags.length > 0 && (
            <section aria-label={t('chat.frame.tags')} className="flex flex-col gap-1">
              <h2 className="px-2 text-xs font-medium text-fg-subtle">{t('chat.links.tags')}</h2>
              <ul className="flex flex-wrap gap-1.5 px-2">
                {tags.map((tag) => (
                  <li key={tag}>
                    <button type="button" onClick={() => window.dispatchEvent(new CustomEvent(FILTER_TAG_EVENT, { detail: { tag } }))} className="rounded-full px-2.5 py-0.5 text-xs text-fg-muted hover:bg-hover hover:text-fg bg-field">#{tag}</button>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </div>
      </PopoverContent>
    </Popover>
  );
}
