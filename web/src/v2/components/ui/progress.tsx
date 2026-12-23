import * as React from 'react';
import { Progress as ProgressPrimitive } from 'radix-ui';
import { cn } from '../../lib/utils';

function Progress({ className, value, max: maxProp, ...props }: React.ComponentProps<typeof ProgressPrimitive.Root>) {
  const safeMax = typeof maxProp === 'number' && Number.isFinite(maxProp) && maxProp > 0 ? maxProp : 100;
  const clamped = typeof value === 'number' && Number.isFinite(value) ? Math.min(safeMax, Math.max(0, value)) : undefined;
  const ratio = clamped !== undefined ? clamped / safeMax : 0;
  return (
    <ProgressPrimitive.Root data-slot="progress" max={safeMax} value={clamped} className={cn('forced-outline relative h-1.5 w-full overflow-hidden rounded-full bg-selected', className)} {...props}>
      <ProgressPrimitive.Indicator
        data-slot="progress-indicator"
        className="forced-fill h-full w-full origin-left rtl:origin-right rounded-full bg-brand transition-transform duration-sm ease-standard motion-reduce:transition-none"
        style={{ transform: `scaleX(${ratio})` }}
      />
    </ProgressPrimitive.Root>
  );
}

export { Progress };
