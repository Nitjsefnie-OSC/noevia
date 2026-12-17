import type { ReactNode } from 'react';
import { RotateCcw } from 'lucide-react';
import '../i18n/settings';
import { useT } from '../i18n';

// The small building blocks every Settings page shares (a titled section, a row, a segmented choice). They live here, not in
// SettingsPanes.tsx, so the pages that SettingsPanes composes can use them without importing it back.

export function Section({ title, hint, children }: { title: string; hint?: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-3">
      <div>
        <h3 className="text-sm font-medium text-fg">{title}</h3>
        {hint && <p className="text-xs text-fg-subtle">{hint}</p>}
      </div>
      {children}
    </section>
  );
}

/** The small icon that sets a row back to its stock value; drawn only while the row differs from stock. */
export function ResetIcon({ label, onReset }: { label: string; onReset: () => void }) {
  const t = useT();
  return (
    <button type="button" data-setting-reset="" aria-label={t('settings.resetRow', { name: label })} title={t('settings.resetRow', { name: label })} onClick={onReset}
      className="inline-flex size-6 items-center justify-center rounded-md text-fg-subtle hover:bg-hover hover:text-fg focus-visible:ring-2 focus-visible:ring-brand">
      <RotateCcw aria-hidden className="size-3.5" strokeWidth={1.75} />
    </button>
  );
}

export function Row({ label, hint, children, isDefault = true, onReset, wrap = false }: { label: string; hint?: string; children: ReactNode; isDefault?: boolean; onReset?: () => void; /** The controls drop under the text when the row is too narrow for both, instead of squeezing the text. */ wrap?: boolean }) {
  return (
    <div className={wrap ? 'flex min-h-touch flex-wrap items-center gap-x-3 gap-y-1 rounded-lg bg-surface p-3' : 'flex min-h-touch items-center gap-3 rounded-lg bg-surface p-3'}>
      <span className={wrap ? 'flex min-w-0 flex-1 basis-48 flex-col' : 'flex min-w-0 flex-1 flex-col'}>
        <span className="flex items-center gap-1.5 text-sm text-fg">{label}{onReset && !isDefault && <ResetIcon label={label} onReset={onReset} />}</span>
        {hint && <span className="break-words text-xs text-fg-subtle">{hint}</span>}
      </span>
      {wrap ? <span className="ml-auto flex shrink-0 items-center gap-1">{children}</span> : children}
    </div>
  );
}

export function Choice<T extends string>({ label, options, value, onChange, disabled }: {
  label: string; options: readonly (readonly [T, string])[]; value: T; onChange: (v: T) => void; disabled?: boolean;
}) {
  return (
    <div className="flex flex-col gap-1.5">
      <span className="text-xs text-fg-muted">{label}</span>
      <div role="radiogroup" aria-label={label} className="flex flex-wrap gap-1 rounded-lg bg-surface p-1">
        {options.map(([id, text]) => (
          <button key={id} type="button" role="radio" aria-checked={value === id} disabled={disabled} onClick={() => onChange(id)}
            className={`flex h-8 flex-1 items-center justify-center whitespace-nowrap rounded-md px-3 text-sm transition-colors duration-fast disabled:opacity-50 ${value === id ? 'bg-elevated font-medium text-fg shadow-raised' : 'text-fg-muted hover:text-fg'}`}>
            {text}
          </button>
        ))}
      </div>
    </div>
  );
}

/** A row of a settings card: title and a one-line hint on the left, the control on the right, and (when `onReset` is given) a small icon that sets the row
 *  back to its stock value. The icon shows only while the value differs from the stock one (`isDefault` false), so a row that is already stock stays quiet. */
export function SettingRow({ label, hint, children, isDefault = true, onReset }: { label: string; hint?: string; children: ReactNode; isDefault?: boolean; onReset?: () => void }) {
  return (
    <div data-setting-row="" className="flex min-h-touch items-center gap-3 px-4 py-3">
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="flex items-center gap-1.5 text-sm text-fg">{label}{onReset && !isDefault && <ResetIcon label={label} onReset={onReset} />}</span>
        {hint && <span className="break-words text-xs text-fg-subtle">{hint}</span>}
      </span>
      <span className="flex shrink-0 items-center gap-2">{children}</span>
    </div>
  );
}

/** A card of rows: one rounded panel with a hairline between rows. */
export function SettingCard({ title, hint, children }: { title?: string; hint?: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-2">
      {title && (
        <div>
          <h3 className="text-sm font-medium text-fg">{title}</h3>
          {hint && <p className="text-xs text-fg-subtle">{hint}</p>}
        </div>
      )}
      <div data-setting-card="" className="flex flex-col divide-y divide-border overflow-hidden rounded-lg bg-surface">{children}</div>
    </section>
  );
}
