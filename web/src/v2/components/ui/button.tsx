import * as React from 'react';
import { Slot } from 'radix-ui';
import { cva, type VariantProps } from 'class-variance-authority';
import { cn } from '../../lib/utils';

const buttonVariants = cva(
  'inline-flex shrink-0 items-center justify-center gap-2 whitespace-nowrap rounded-md text-sm font-medium transition-colors duration-instant outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg]:size-4 [&_svg]:shrink-0',
  {
    variants: {
      variant: {
        default: 'bg-primary text-primary-foreground hover:opacity-90',
        brand: 'bg-brand text-brand-fg hover:opacity-90',
        destructive: 'bg-destructive text-brand-fg hover:opacity-90',
        outline: 'bg-field text-fg hover:bg-field-hover',
        secondary: 'bg-field text-fg hover:bg-field-hover',
        ghost: 'text-fg-muted hover:bg-hover hover:text-fg',
        link: 'text-brand underline-offset-4 hover:underline',
      },
      size: {
        // #230: on the phone layout every size has a 44 x 44 px box (the min-h-touch and min-w-touch utilities under the phone variant); desktop sizes are unchanged.
        // L31: on a phone every button is a capsule (the iOS shape); an 8 px corner on a 44 px button read as an old web form.
        default: 'h-control px-4 phone:min-h-touch phone:min-w-touch phone:rounded-full phone:px-5 phone:transition-[color,background-color,transform] phone:active:scale-[.97] phone:motion-reduce:active:scale-100',
        sm: 'h-8 px-3 phone:min-h-touch phone:min-w-touch phone:rounded-full phone:px-4 phone:transition-[color,background-color,transform] phone:active:scale-[.97] phone:motion-reduce:active:scale-100',
        lg: 'h-11 px-6 phone:min-w-touch phone:rounded-full phone:transition-[color,background-color,transform] phone:active:scale-[.97] phone:motion-reduce:active:scale-100',
        icon: 'size-control phone:min-h-touch phone:min-w-touch phone:rounded-full',
        'icon-sm': 'size-8 phone:min-h-touch phone:min-w-touch phone:rounded-full',
        round: 'size-8 rounded-full phone:min-h-touch phone:min-w-touch',
        // A small remove button inside a chip: the chip keeps its size, the hit area grows to 44 x 44 around it (phone:tap, an ::after).
        chip: 'size-6 rounded-full phone:tap',
      },
    },
    defaultVariants: { variant: 'default', size: 'default' },
  },
);

function Button({
  className,
  variant,
  size,
  asChild = false,
  ...props
}: React.ComponentProps<'button'> & VariantProps<typeof buttonVariants> & { asChild?: boolean }) {
  const Comp = asChild ? Slot.Root : 'button';
  // Icon-only buttons have no visible text: give them a hover tooltip from their accessible name.
  const iconOnly = size === 'icon' || size === 'icon-sm' || size === 'round' || size === 'chip';
  const title = props.title ?? (iconOnly && typeof props['aria-label'] === 'string' ? props['aria-label'] : undefined);
  return <Comp data-slot="button" data-tap={size === 'chip' ? 'own' : undefined} className={cn(buttonVariants({ variant, size, className }))} {...props} title={title} />;
}

export { Button, buttonVariants };
