import type { ComponentProps, ElementType, ReactNode } from 'react';
import { ShieldAlert } from 'lucide-react';
import { cn } from '../lib/utils';
import { showDirectionControls } from '../../shared/visible-controls';
import '../i18n/common';
import { useT } from '../i18n';
import { Button } from './ui/button';

// The one look for "the app is asking you before it acts": amber edge, amber shield, the full action, then Approve and Deny. Only the app draws
// it. A card written by the model (src/v2/genui) must never import this file or use `nv-approval`, and the colours are fixed in tokens.css so a
// theme, a mod or Theme Studio cannot soften them (tests/client/v2-approval-card.test.cjs).

type CardProps = {
  as?: ElementType;
  /** The action, in full. It wraps and is never cut. */
  title: ReactNode;
  /** false once it is answered: the card goes quiet, because nothing is being asked any more. */
  open?: boolean;
  /** Who asks, why, what it touches. */
  children?: ReactNode;
  /** The buttons, in one order everywhere: Approve, Deny, then the wider permission. */
  actions?: ReactNode;
  /** A short line under the buttons. */
  note?: ReactNode;
  className?: string;
} & Omit<ComponentProps<'div'>, 'title' | 'children'>;

export function ApprovalCard({ as: Tag = 'div', title, open = true, children, actions, note, className, ...rest }: CardProps) {
  const t = useT();
  return (
    <Tag {...rest} data-approval={open ? 'open' : 'answered'} className={cn('flex min-w-0 flex-col gap-3 p-4 text-sm', open ? 'nv-approval' : 'rounded-lg bg-surface text-fg', className)}>
      <div className="flex min-w-0 flex-col gap-2">
        {open && <p className="flex items-center gap-2 font-semibold text-warning"><ShieldAlert className="size-4 shrink-0" strokeWidth={1.75} aria-hidden /><span>{t('common.approvalNeeded')}</span></p>}
        <div className="min-w-0 break-words text-base leading-snug text-fg">{title}</div>
      </div>
      {children}
      {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
      {note && <p className="text-xs text-fg-muted">{note}</p>}
    </Tag>
  );
}

type Press = Omit<ComponentProps<typeof Button>, 'variant' | 'size'>;
// A finger gets 44 px on any screen, also a phone on its side, which is wide enough for the desktop layout.
const TOUCH = 'pointer-coarse:min-h-touch';
export const ApproveButton = (props: Press) => <Button type="button" size="sm" {...props} className={cn(TOUCH, props.className)} variant="brand" />;
export const DenyButton = (props: Press) => <Button type="button" size="sm" {...props} className={cn(TOUCH, props.className)} variant="secondary" />;
/** The wider permission ("Allow for this chat"): there when it applies, never the loudest. */
export const AllowMoreButton = (props: Press) => <Button type="button" size="sm" {...props} className={cn(TOUCH, props.className)} variant="ghost" />;

/** A call's arguments as name and value rows. Anything the rows could not show exactly (not an object, not valid, a name used twice) stays as the
 *  raw text, so what is approved is what is read. */
export function argRows(args: string | undefined): [string, string][] | null {
  if (!args) return null;
  try {
    const v: unknown = JSON.parse(args);
    if (!v || typeof v !== 'object' || Array.isArray(v)) return null;
    if (JSON.stringify(v) !== args.trim() && JSON.stringify(v, null, 2) !== args.trim()) return null;
    return Object.entries(v).map(([k, x]) => [k, typeof x === 'string' ? x : JSON.stringify(x, null, 2)]);
  } catch { return null; }
}

export function CallArguments({ args }: { args: string | undefined }) {
  const t = useT();
  if (!args || args.trim() === '{}') return null;
  const rows = argRows(args);
  const box = 'max-h-64 overflow-auto rounded-md bg-bg px-3 py-2 text-xs';
  if (!rows) return <pre tabIndex={0} aria-label={t('common.details')} data-approval-call className={cn(box, 'whitespace-pre-wrap break-words font-mono text-fg')}>{showDirectionControls(args)}</pre>;
  return (
    <dl tabIndex={0} aria-label={t('common.details')} data-approval-call className={cn(box, 'flex flex-col gap-2')}>
      {rows.map(([k, v]) => (
        <div key={k} className="min-w-0">
          <dt className="break-words text-fg-muted">{showDirectionControls(k)}</dt>
          <dd className="whitespace-pre-wrap break-words text-fg">{showDirectionControls(v)}</dd>
        </div>
      ))}
    </dl>
  );
}
