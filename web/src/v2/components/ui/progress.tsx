import * as React from 'react';
import { Progress as ProgressPrimitive } from 'radix-ui';
import { cn } from '../../lib/utils';

function Progress({ className, value, max: maxProp, ...props }: React.ComponentProps<typeof ProgressPrimitive.Root>) {
  const max = typeof maxProp === 'number' && Number.isFinite(maxProp) && maxProp > 0 ? maxProp : 100;
  const raw = typeof value === 'number' && Number.isFinite(value) ? value : 0;
  const ratio = Math.max(0, Math.min(1, raw / max));
  return (
    <ProgressPrimitive.Root data-slot="progress" max={max} value={Number.isFinite(value) ? value : undefined} className={cn('relative h-1.5 w-full overflow-hidden rounded-full bg-selected', className)} {...props}>
      <ProgressPrimitive.Indicator
        data-slot="progress-indicator"
        className="h-full w-full origin-left rtl:origin-right rounded-full bg-brand transition-transform duration-sm ease-standard motion-reduce:transition-none"
        style={{ transform: `scaleX(${ratio})` }}
      />
    </ProgressPrimitive.Root>
  );
}

export { Progress };
