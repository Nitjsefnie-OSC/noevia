import * as React from 'react';
import { Tabs as TabsPrimitive } from 'radix-ui';
import { cn } from '../../lib/utils';

function Tabs({ className, ...props }: React.ComponentProps<typeof TabsPrimitive.Root>) {
  return <TabsPrimitive.Root data-slot="tabs" className={cn('flex flex-col gap-4', className)} {...props} />;
}
/**
 * Keeps the open tab in view when the row is wider than its page (German, large text), and says in data-more which side has more, for the fade in
 * tokens.css. It moves only the row's own scroll position: scrollIntoView would move the page too.
 */
function useOpenTabInView() {
  const ref = React.useRef<HTMLDivElement>(null);
  React.useLayoutEffect(() => {
    const list = ref.current;
    if (!list) return;
    const edges = () => {
      const start = list.scrollLeft > 1;
      const end = list.scrollLeft + list.clientWidth < list.scrollWidth - 1;
      if (start || end) list.dataset.more = start && end ? 'both' : start ? 'start' : 'end';
      else delete list.dataset.more;
    };
    const show = () => {
      const tab = list.querySelector<HTMLElement>('[role="tab"][data-state="active"]');
      if (tab && list.scrollWidth > list.clientWidth) {
        const row = list.getBoundingClientRect();
        const box = tab.getBoundingClientRect();
        list.scrollLeft += box.left + box.width / 2 - (row.left + row.width / 2);
      }
      edges();
    };
    show();
    list.addEventListener('scroll', edges, { passive: true });
    const opened = typeof MutationObserver === 'undefined' ? null : new MutationObserver((records) => { if (records.some((x) => x.type === 'attributes')) show(); else edges(); });
    opened?.observe(list, { subtree: true, childList: true, attributes: true, attributeFilter: ['data-state'] });
    const sized = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(show);
    sized?.observe(list);
    return () => { list.removeEventListener('scroll', edges); opened?.disconnect(); sized?.disconnect(); };
  }, []);
  return ref;
}
/** On a phone's page this is a flat row over the whole width with a short line under the open tab (tokens.css, "Flat tabs"); elsewhere the capsule. */
function TabsList({ className, ...props }: React.ComponentProps<typeof TabsPrimitive.List>) {
  const ref = useOpenTabInView();
  return <TabsPrimitive.List ref={ref} data-slot="tabs-list" className={cn('inline-flex w-fit items-center gap-1 rounded-full bg-surface p-1', className)} {...props} />;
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
