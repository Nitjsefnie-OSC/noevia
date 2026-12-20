import * as React from 'react';
import { Tabs as TabsPrimitive } from 'radix-ui';
import { cn } from '../../lib/utils';

function Tabs({ className, ...props }: React.ComponentProps<typeof TabsPrimitive.Root>) {
  return <TabsPrimitive.Root data-slot="tabs" className={cn('flex flex-col gap-4', className)} {...props} />;
}
function TabsList({ className, ...props }: React.ComponentProps<typeof TabsPrimitive.List>) {
  return <TabsPrimitive.List data-slot="tabs-list" className={cn('inline-flex w-fit items-center gap-1 rounded-full bg-surface p-1', className)} {...props} />;
}
function TabsTrigger({ className, ...props }: React.ComponentProps<typeof TabsPrimitive.Trigger>) {
  return (
    <TabsPrimitive.Trigger
      data-slot="tabs-trigger"
      className={cn('inline-flex h-8 phone:min-h-touch shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full px-3 text-sm text-fg-muted transition-colors duration-fast hover:text-fg data-[state=active]:bg-selected data-[state=active]:font-medium data-[state=active]:text-fg [&_svg]:size-4', className)}
      {...props}
    />
  );
}
function TabsContent({ className, ...props }: React.ComponentProps<typeof TabsPrimitive.Content>) {
  return <TabsPrimitive.Content data-slot="tabs-content" className={cn('nv-tab-in rounded-md outline-none focus-visible:ring-2 focus-visible:ring-ring', className)} {...props} />;
}

export { Tabs, TabsList, TabsTrigger, TabsContent };
