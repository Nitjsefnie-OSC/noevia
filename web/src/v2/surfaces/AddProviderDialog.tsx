import { useContext, useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react';
import type { Machine, MachinesView } from '../../shared/machines-api';
import { createProvider, type ProviderDriver, type ProviderDriverField } from '../../shared/providers-api';
import type { Provider } from '../../shared/types';
import { SecretInput } from '../components/SecretInput';
import { Button } from '../components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '../components/ui/dialog';
import { Input } from '../components/ui/input';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '../components/ui/select';
import { useFeature } from '../data/features';
import { SessionContext } from '../data/session';
import { useT } from '../i18n';
import '../i18n/account';
import '../i18n/engine';
import { plainError } from '../lib/errors';
import { machineDisplayName, mergeDuplicateMachines } from '../lib/machines-view';
import { buildMachineBaseUrl } from '../lib/provider-status';
import { ChatGptCard } from '../shell/ChatGptSection';

export interface AddProviderPrefill {
  driverId: string;
  baseUrl: string;
  machineId: string | null;
  label?: string;
}

export interface AddProviderDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  drivers: readonly ProviderDriver[];
  machines: MachinesView | null;
  prefill: AddProviderPrefill | null;
  onCreated: (created?: Provider) => Promise<void> | void;
  renderDriverIcon: (icon: string, className?: string) => ReactNode;
}

const NONE_MACHINE = '__none__';
const CORE_KEYS = new Set(['label', 'baseUrl', 'apiKey', 'machineId']);

function resolveDriverForPrefill(driverId: string, drivers: readonly ProviderDriver[]): ProviderDriver {
  const existing = drivers.find((d) => d.id === driverId);
  if (existing) return existing;
  return {
    id: driverId,
    label: driverId,
    icon: 'plug',
    featured: true,
    defaultBaseUrl: null,
    defaultPort: null,
    fields: [],
    keyRequired: false,
  };
}

export function AddProviderDialog({
  open,
  onOpenChange,
  drivers,
  machines,
  prefill,
  onCreated,
  renderDriverIcon,
}: AddProviderDialogProps) {
  const t = useT();
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  const signIns = useFeature('cliSignIn');
  // One way per provider: with the accounts' own sign-ins on, ChatGPT is signed in to on its card, not here.
  const chatgptOAuthOn = useFeature('chatgptOAuth').on && signIns.known && !signIns.on;
  const [pickedDriver, setPickedDriver] = useState<ProviderDriver | null>(null);
  const [showMore, setShowMore] = useState(false);
  const [values, setValues] = useState<Record<string, string>>({});
  const [shared, setShared] = useState(false);
  const [baseUrlAuto, setBaseUrlAuto] = useState(true);
  const [submitting, setSubmitting] = useState(false);
  const [pendingCreated, setPendingCreated] = useState<Provider | null>(null);
  const [error, setError] = useState<string | null>(null);
  const pendingCreatedRef = useRef<Provider | null>(null);
  const driversRef = useRef(drivers);
  driversRef.current = drivers;

  const mergedMachines = useMemo(() => (machines ? mergeDuplicateMachines(machines) : null), [machines]);
  const machineList: readonly Machine[] = mergedMachines?.machines ?? [];

  const clearFormState = (resetShowMore = false) => {
    setPickedDriver(null);
    setValues({});
    setShared(false);
    setBaseUrlAuto(true);
    setError(null);
    setSubmitting(false);
    if (resetShowMore) setShowMore(false);
    pendingCreatedRef.current = null;
    setPendingCreated(null);
  };

  useEffect(() => {
    if (!open) {
      clearFormState(true);
      return;
    }
    setError(null);
    setSubmitting(false);
    setShowMore(false);
    setShared(false);
    pendingCreatedRef.current = null;
    setPendingCreated(null);
    if (prefill) {
      const driver = resolveDriverForPrefill(prefill.driverId, driversRef.current);
      setPickedDriver(driver);
      setValues({
        label: prefill.label ?? '',
        baseUrl: prefill.baseUrl,
        machineId: prefill.machineId ?? '',
        apiKey: '',
      });
      setBaseUrlAuto(false);
    } else {
      setPickedDriver(null);
      setValues({});
      setBaseUrlAuto(true);
    }
  }, [open, prefill]);

  const availableDrivers = useMemo(
    () => (chatgptOAuthOn ? drivers : drivers.filter((d) => d.id !== 'chatgpt')),
    [drivers, chatgptOAuthOn],
  );
  const featuredDrivers = useMemo(() => availableDrivers.filter((d) => d.featured), [availableDrivers]);
  const extraDrivers = useMemo(() => availableDrivers.filter((d) => !d.featured), [availableDrivers]);
  const visibleDrivers = showMore || featuredDrivers.length === 0 ? [...featuredDrivers, ...extraDrivers] : featuredDrivers;

  const selectDriver = (driver: ProviderDriver) => {
    setPickedDriver(driver);
    setError(null);
    setValues({
      label: '',
      baseUrl: driver.defaultBaseUrl ?? '',
      apiKey: '',
      machineId: '',
    });
    setShared(false);
    setBaseUrlAuto(true);
    pendingCreatedRef.current = null;
    setPendingCreated(null);
  };

  const formFields = useMemo((): ProviderDriverField[] => {
    if (!pickedDriver) return [];
    const byKey = new Map(pickedDriver.fields.map((f) => [f.key, f]));
    const out: ProviderDriverField[] = [];

    out.push(
      byKey.get('label') ?? {
        key: 'label',
        label: t('ai.providers.wizard.fieldLabel'),
        kind: 'text',
        required: true,
      },
    );

    const machineField = byKey.get('machineId');
    if (machineField || pickedDriver.defaultPort !== null) {
      out.push(
        machineField ?? {
          key: 'machineId',
          label: t('ai.providers.wizard.fieldMachine'),
          kind: 'text',
          required: false,
        },
      );
    }

    out.push(
      byKey.get('baseUrl') ?? {
        key: 'baseUrl',
        label: t('ai.providers.wizard.fieldBaseUrl'),
        kind: 'url',
        required: true,
      },
    );

    const apiKeyField = byKey.get('apiKey');
    if (apiKeyField || pickedDriver.keyRequired) {
      out.push(
        apiKeyField ?? {
          key: 'apiKey',
          label: t('ai.providers.wizard.fieldApiKey'),
          kind: 'secret',
          required: pickedDriver.keyRequired,
        },
      );
    }

    for (const f of pickedDriver.fields) {
      if (!CORE_KEYS.has(f.key)) out.push(f);
    }
    return out;
  }, [pickedDriver, t]);

  const handleMachineChange = (nextId: string) => {
    const cleanId = nextId === NONE_MACHINE ? '' : nextId;
    setValues((prev) => {
      const next: Record<string, string> = { ...prev, machineId: cleanId };
      if (pickedDriver && pickedDriver.defaultPort !== null && (baseUrlAuto || !prev.baseUrl?.trim())) {
        const machine = machineList.find((m) => m.id === cleanId);
        if (machine) {
          const built = buildMachineBaseUrl(machine, pickedDriver.defaultPort);
          if (built) next.baseUrl = built;
        }
      }
      return next;
    });
  };

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!pickedDriver || submitting) return;

    setSubmitting(true);
    setError(null);
    try {
      let created = pendingCreatedRef.current;
      if (!created) {
        for (const field of formFields) {
          if (field.required && !(values[field.key] ?? '').trim()) {
            setError(t('ai.providers.wizard.requiredField', { field: field.label }));
            setSubmitting(false);
            return;
          }
        }

        const payload: Record<string, unknown> = {
          label: (values.label ?? '').trim(),
          baseUrl: (values.baseUrl ?? '').trim(),
          driver: pickedDriver.id,
          enabled: true,
          ...(isAdmin ? { shared } : {}),
        };
        const apiKey = (values.apiKey ?? '').trim();
        if (apiKey) payload.apiKey = apiKey;
        const machineId = (values.machineId ?? '').trim();
        if (machineId) payload.machineId = machineId;

        for (const field of formFields) {
          if (CORE_KEYS.has(field.key)) continue;
          const raw = (values[field.key] ?? '').trim();
          if (!raw) continue;
          if (field.kind === 'int') {
            const num = Number.parseInt(raw, 10);
            if (Number.isFinite(num)) payload[field.key] = num;
          } else {
            payload[field.key] = raw;
          }
        }

        created = await createProvider(payload as Parameters<typeof createProvider>[0]);
        pendingCreatedRef.current = created;
        setPendingCreated(created);
        // Clear secrets and form values immediately once createProvider resolves.
        setValues({});
        setShared(false);
        setBaseUrlAuto(true);
      }

      await onCreated(created);
      pendingCreatedRef.current = null;
      setPendingCreated(null);
      onOpenChange(false);
    } catch (err: unknown) {
      setError(plainError(err, t('ai.providers.wizard.createFailed')));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent data-add-provider-dialog>
        {!pickedDriver ? (
          <>
            <DialogHeader>
              <DialogTitle>{t('ai.providers.wizard.pickTitle')}</DialogTitle>
              <DialogDescription>{t('ai.providers.wizard.pickDescription')}</DialogDescription>
            </DialogHeader>

            {visibleDrivers.length === 0 ? (
              <p className="text-sm text-fg-muted">{t('ai.providers.wizard.noDrivers')}</p>
            ) : (
              <div className="flex flex-col gap-2" data-wizard-drivers>
                {visibleDrivers.map((driver) => (
                  <button
                    key={driver.id}
                    type="button"
                    data-driver-option={driver.id}
                    onClick={() => selectDriver(driver)}
                    className="flex w-full cursor-pointer items-center gap-3 rounded-lg bg-field px-3 py-2.5 phone:min-h-touch text-left text-sm font-medium text-fg transition-colors duration-instant outline-none hover:bg-hover focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    {renderDriverIcon(driver.icon, 'size-4 shrink-0 text-fg-muted')}
                    <span className="min-w-0 flex-1 truncate">{driver.label}</span>
                  </button>
                ))}
              </div>
            )}

            {extraDrivers.length > 0 && (
              <div className="flex justify-start">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  data-wizard-show-more
                  onClick={() => setShowMore((s) => !s)}
                >
                  {t(showMore ? 'ai.providers.wizard.showFewer' : 'ai.providers.wizard.showMore')}
                </Button>
              </div>
            )}

            <DialogFooter>
              <Button type="button" variant="ghost" onClick={() => onOpenChange(false)}>
                {t('ai.providers.wizard.cancel')}
              </Button>
            </DialogFooter>
          </>
        ) : pickedDriver.id === 'chatgpt' ? (
          <div className="flex flex-col gap-4" data-wizard-chatgpt>
            <DialogHeader>
              <DialogTitle className="flex items-center gap-2">
                {renderDriverIcon(pickedDriver.icon, 'size-5 shrink-0 text-fg-muted')}
                <span>{pickedDriver.label}</span>
              </DialogTitle>
              <DialogDescription>{t('account.gpt.hint')}</DialogDescription>
            </DialogHeader>
            <ChatGptCard
              onChanged={() => {
                setError(null);
                void Promise.resolve()
                  .then(() => onCreated())
                  .catch((err: unknown) => {
                    setError(plainError(err, t('ai.providers.wizard.createFailed')));
                  });
              }}
            />
            {error && (
              <p role="alert" data-wizard-error className="text-sm text-danger">
                {error}
              </p>
            )}
            <DialogFooter>
              {!prefill && (
                <Button
                  type="button"
                  variant="ghost"
                  data-wizard-back
                  onClick={() => clearFormState(false)}
                >
                  {t('ai.providers.wizard.back')}
                </Button>
              )}
              <Button type="button" variant="ghost" onClick={() => onOpenChange(false)}>
                {t('ai.providers.wizard.cancel')}
              </Button>
            </DialogFooter>
          </div>
        ) : (
          <form noValidate onSubmit={(e) => void handleSubmit(e)} className="flex flex-col gap-4" data-wizard-form>
            <DialogHeader>
              <DialogTitle className="flex items-center gap-2">
                {renderDriverIcon(pickedDriver.icon, 'size-5 shrink-0 text-fg-muted')}
                <span>{pickedDriver.label}</span>
              </DialogTitle>
              <DialogDescription>{t('ai.providers.wizard.formDescription')}</DialogDescription>
            </DialogHeader>

            <div className="flex flex-col gap-3">
              {formFields.map((field) => {
                const inputId = `add-provider-${field.key}`;
                const val = values[field.key] ?? '';

                if (field.key === 'machineId' && machineList.length > 0) {
                  return (
                    <div key={field.key} className="flex flex-col gap-1.5">
                      <label htmlFor={inputId} className="text-xs font-medium text-fg-subtle">
                        {field.label}
                      </label>
                      <Select value={val || NONE_MACHINE} disabled={submitting || Boolean(pendingCreated)} onValueChange={handleMachineChange}>
                        <SelectTrigger id={inputId} data-wizard-field={field.key} className="w-full justify-between bg-field px-3">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value={NONE_MACHINE}>{t('ai.providers.wizard.machineNone')}</SelectItem>
                          {machineList.map((m) => (
                            <SelectItem key={m.id} value={m.id}>
                              {machineDisplayName(m, mergedMachines?.services ?? [], m.id)}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </div>
                  );
                }

                return (
                  <div key={field.key} className="flex flex-col gap-1.5">
                    <label htmlFor={inputId} className="text-xs font-medium text-fg-subtle">
                      {field.label}
                    </label>
                    {field.kind === 'secret' ? (
                      <SecretInput
                        id={inputId}
                        data-wizard-field={field.key}
                        value={val}
                        required={field.required}
                        disabled={submitting || Boolean(pendingCreated)}
                        onChange={(e) => setValues((prev) => ({ ...prev, [field.key]: e.target.value }))}
                      />
                    ) : (
                      <Input
                        id={inputId}
                        data-wizard-field={field.key}
                        type={field.kind === 'url' ? 'url' : field.kind === 'int' ? 'number' : 'text'}
                        inputMode={field.kind === 'int' ? 'numeric' : undefined}
                        step={field.kind === 'int' ? 1 : undefined}
                        value={val}
                        required={field.required}
                        disabled={submitting || Boolean(pendingCreated)}
                        onChange={(e) => {
                          const nextVal = e.target.value;
                          if (field.key === 'baseUrl') setBaseUrlAuto(false);
                          setValues((prev) => ({ ...prev, [field.key]: nextVal }));
                        }}
                      />
                    )}
                  </div>
                );
              })}

              {isAdmin && (
                <label className="flex items-start gap-2 text-sm text-fg">
                  <input
                    type="checkbox"
                    className="mt-1 accent-brand"
                    data-wizard-field="shared"
                    checked={shared}
                    disabled={submitting || Boolean(pendingCreated)}
                    onChange={(e) => setShared(e.target.checked)}
                  />
                  <span>
                    {t('account.prov.share')}
                    <span className="block text-xs text-fg-subtle">{t('account.prov.shareHint')}</span>
                  </span>
                </label>
              )}
            </div>

            {error && (
              <p role="alert" data-wizard-error className="text-sm text-danger">
                {error}
              </p>
            )}

            <DialogFooter>
              {!prefill && (
                <Button
                  type="button"
                  variant="ghost"
                  data-wizard-back
                  disabled={submitting}
                  onClick={() => clearFormState(false)}
                >
                  {t('ai.providers.wizard.back')}
                </Button>
              )}
              <Button type="button" variant="ghost" disabled={submitting} onClick={() => onOpenChange(false)}>
                {t('ai.providers.wizard.cancel')}
              </Button>
              <Button type="submit" disabled={submitting} aria-busy={submitting} data-wizard-submit>
                {t(submitting ? 'ai.providers.wizard.submitting' : 'ai.providers.wizard.submit')}
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
