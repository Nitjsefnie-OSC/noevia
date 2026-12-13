import { useState } from 'react';
import { Shield, Trash2 } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Switch } from '../components/ui/switch';
import { modTokenKeys, parseThemeModJson, type useMods } from './mods';
import '../i18n/settings';
import { useT } from '../i18n';

const MOD_PLACEHOLDER = '{"name":"Soft Geometric","version":"1.0.0","theme":{"radius":"soft","fontUi":"geometric"}}';

/** Settings > Mods: declarative theme mods imported by paste, toggled live, and persisted per device. */
export function ModsPane({ modsState }: { modsState: ReturnType<typeof useMods> }) {
  const t = useT();
  const { mods, installMod, toggleMod, removeMod } = modsState;
  const [importText, setImportText] = useState('');
  const [importErr, setImportErr] = useState('');
  const [importOk, setImportOk] = useState('');

  const handleImport = () => {
    const res = parseThemeModJson(importText);
    if (!res.ok) {
      setImportOk('');
      if (res.error === 'keys' && res.badKeys?.length) {
        setImportErr(t('settings.mods.importErrKeys', { keys: res.badKeys.join(', ') }));
      } else if (res.error === 'unsafe') {
        setImportErr(t('settings.mods.importErrUnsafe'));
      } else if (res.error === 'value' && res.field) {
        setImportErr(t('settings.mods.importErrValue', { field: res.field }));
      } else if (res.error === 'empty') {
        setImportErr(t('settings.mods.importErrEmpty'));
      } else if (res.error === 'size') {
        setImportErr(t('settings.mods.importErrSize'));
      } else {
        setImportErr(t('settings.mods.importErrInvalid'));
      }
      return;
    }
    setImportErr('');
    installMod(res.mod);
    setImportOk(t('settings.mods.importOk', { name: res.mod.name }));
    setImportText('');
  };

  return (
    <div className="flex flex-col gap-6" data-mods-view="">
      <p className="text-sm text-fg-muted">{t('settings.mods.intro')}</p>

      <div role="note" className="flex items-start gap-3 rounded-lg bg-surface p-3 text-xs text-fg-muted">
        <Shield className="mt-0.5 size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-hidden />
        <div className="min-w-0 flex-1">
          <div className="font-medium text-fg">{t('settings.mods.boundaryTitle')}</div>
          <p className="mt-0.5 text-fg-subtle">{t('settings.mods.boundaryBody')}</p>
        </div>
      </div>

      <section className="flex flex-col gap-2">
        <h3 className="text-sm font-medium text-fg">{t('settings.mods.importTitle')}</h3>
        <p className="text-xs text-fg-subtle">{t('settings.mods.importHint')}</p>
        <div className="flex flex-col gap-2">
          <label htmlFor="mods-import-json" className="text-xs text-fg-muted">
            {t('settings.mods.importLabel')}
          </label>
          <textarea
            id="mods-import-json"
            data-mods-import-input=""
            rows={4}
            value={importText}
            onChange={(e) => setImportText(e.target.value)}
            placeholder={MOD_PLACEHOLDER}
            className="w-full rounded-md bg-bg p-2 font-mono text-xs text-fg"
          />
          {importErr && (
            <p role="alert" data-mods-import-error="" className="text-xs text-danger">
              {importErr}
            </p>
          )}
          {importOk && (
            <p role="status" data-mods-import-ok="" className="text-xs text-fg-muted">
              {importOk}
            </p>
          )}
          <div className="flex items-center gap-2">
            <Button type="button" size="sm" onClick={handleImport} data-mods-import-btn="">
              {t('settings.mods.importBtn')}
            </Button>
          </div>
        </div>
      </section>

      <section className="flex flex-col gap-2">
        <h3 className="text-sm font-medium text-fg">{t('settings.mods.installedTitle')}</h3>
        <p className="text-xs text-fg-subtle">{t('settings.mods.installedHint')}</p>
        {mods.length === 0 ? (
          <p data-mods-empty="" className="rounded-lg bg-surface p-3 text-xs text-fg-subtle">
            {t('settings.mods.empty')}
          </p>
        ) : (
          <ul className="flex flex-col gap-1.5" data-mods-list="">
            {mods.map((mod) => {
              const tokens = modTokenKeys(mod);
              return (
                <li
                  key={mod.id}
                  data-mods-item={mod.id}
                  className="flex min-h-touch flex-wrap items-center gap-2 rounded-lg bg-surface p-2.5"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-baseline gap-1.5">
                      <span className="truncate text-sm font-medium text-fg">{mod.name}</span>
                      <span className="rounded bg-field px-1.5 py-0.5 font-mono text-xs text-fg-muted">
                        {t('settings.mods.versionLabel', { version: mod.version })}
                      </span>
                    </div>
                    <div className="truncate font-mono text-xs text-fg-subtle">
                      {tokens.join(' · ')}
                    </div>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <Switch
                      data-mods-toggle={mod.id}
                      aria-label={t('settings.mods.toggleAria', { name: mod.name })}
                      checked={mod.enabled}
                      onCheckedChange={(checked) => toggleMod(mod.id, checked)}
                    />
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-sm"
                      data-mods-remove={mod.id}
                      aria-label={t('settings.mods.removeAria', { name: mod.name })}
                      onClick={() => removeMod(mod.id)}
                    >
                      <Trash2 className="size-4" strokeWidth={1.75} aria-hidden />
                    </Button>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </section>
    </div>
  );
}
