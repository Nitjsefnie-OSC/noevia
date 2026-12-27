import { useState } from 'react';
import { Copy, RotateCcw, Shield, Trash2 } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Switch } from '../components/ui/switch';
import { modTokenKeys, parseThemeModJson, type InstalledMod, type useMods } from './mods';
import { buildModFromPreset, ModsChooser, ModsPreviewPanel, type CuratedModPreset } from './ModsPreview';
import { DescribeChange } from './DescribeChange';
import '../i18n/settings';
import { useT } from '../i18n';

const MOD_PLACEHOLDER = '{"name":"Soft Geometric","version":"1.0.0","theme":{"radius":"soft","fontUi":"geometric"}}';

/** Settings > Mods: choose -> preview -> apply/decline -> undo flow plus validated declarative JSON import/export. */
export function ModsPane({ modsState }: { modsState: ReturnType<typeof useMods> }) {
  const t = useT();
  const { mods, installMod, toggleMod, removeMod, setModColors } = modsState;
  const [selectedPreset, setSelectedPreset] = useState<CuratedModPreset | null>(null);
  const [lastApplied, setLastApplied] = useState<{ id: string; name: string } | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [importText, setImportText] = useState('');
  const [importErr, setImportErr] = useState('');
  const [importOk, setImportOk] = useState('');

  const applyPreset = () => {
    if (!selectedPreset) return;
    const name = t(selectedPreset.nameKey);
    const mod = buildModFromPreset(selectedPreset, name);
    installMod(mod);
    setLastApplied({ id: mod.id, name: mod.name });
    setSelectedPreset(null);
  };

  const handleUndo = () => {
    if (!lastApplied) return;
    removeMod(lastApplied.id);
    setLastApplied(null);
  };

  const handleExport = (mod: InstalledMod) => {
    const payload = JSON.stringify({ name: mod.name, version: mod.version, theme: mod.theme }, null, 2);
    setCopiedId(null);
    // Say "Copied" only once the clipboard really took it.
    void navigator.clipboard?.writeText(payload).then(() => setCopiedId(mod.id), () => undefined);
  };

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
    setLastApplied({ id: res.mod.id, name: res.mod.name });
    setImportOk(t('settings.mods.importOk', { name: res.mod.name }));
    setImportText('');
  };

  return (
    <div className="flex flex-col gap-6" data-mods-view="">
      <p className="text-sm text-fg-muted">{t('settings.mods.intro')}</p>

      <div role="note" data-mods-safety-notice="" className="flex items-start gap-3 rounded-lg bg-surface p-3 text-xs text-fg-muted">
        <Shield className="mt-0.5 size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-hidden />
        <div className="min-w-0 flex-1">
          <div className="font-medium text-fg">{t('settings.mods.boundaryTitle')}</div>
          <p className="mt-0.5 text-fg-subtle">{t('settings.mods.boundaryBody')}</p>
        </div>
      </div>

      <DescribeChange
        taken={mods.map((m) => m.name)}
        onKeep={(mod) => { installMod(mod); setLastApplied({ id: mod.id, name: mod.name }); }}
      />

      {lastApplied && mods.some((m) => m.id === lastApplied.id) && (
        <div role="status" data-mods-undo="" className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-surface px-3 py-2 text-xs text-fg-muted">
          <span>{t('settings.mods.appliedNote', { name: lastApplied.name })}</span>
          <Button variant="ghost" size="sm" className="min-h-touch" data-mods-undo-btn="" onClick={handleUndo}>
            <RotateCcw className="size-3.5" strokeWidth={1.75} aria-hidden />
            {t('settings.mods.undo')}
          </Button>
        </div>
      )}

      <ModsChooser
        selectedId={selectedPreset?.id ?? null}
        onSelect={(preset) => setSelectedPreset((cur) => (cur?.id === preset.id ? null : preset))}
      />

      {selectedPreset && (
        <ModsPreviewPanel
          preset={selectedPreset}
          onApply={applyPreset}
          onDecline={() => setSelectedPreset(null)}
        />
      )}

      <section className="flex flex-col gap-2">
        <h3 className="text-sm font-medium text-fg">{t('settings.mods.installedTitle')}</h3>
        <p className="text-xs text-fg-subtle">{t('settings.mods.installedHint')}</p>
        {mods.length === 0 ? (
          <p className="text-xs text-fg-subtle">{t('settings.mods.empty')}</p>
        ) : (
          <ul className="flex flex-col gap-2">
            {mods.map((mod) => {
              const keys = modTokenKeys(mod);
              return (
                <li
                  key={mod.id}
                  data-mods-item={mod.id}
                  className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-surface p-3"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="truncate text-sm font-medium text-fg">{mod.name}</span>
                      <span className="text-xs text-fg-subtle">{t('settings.mods.versionLabel', { version: mod.version })}</span>
                    </div>
                    <p className="truncate text-xs text-fg-subtle">{keys.join(', ')}</p>
                    {mod.enabled && mod.colorsOff && (
                      <p data-mods-colors-off={mod.id} className="flex flex-wrap items-center gap-x-2 text-xs text-fg-muted">
                        {t('settings.mods.colorsOff')}
                        <Button variant="ghost" size="sm" className="min-h-touch" data-mods-colors-on={mod.id} onClick={() => setModColors([mod.id], true)}>{t('settings.mods.colorsOn')}</Button>
                      </p>
                    )}
                  </div>
                  <div className="flex items-center gap-1.5">
                    <Switch
                      checked={mod.enabled}
                      data-mods-toggle={mod.id}
                      aria-label={t('settings.mods.toggleAria', { name: mod.name })}
                      onCheckedChange={() => toggleMod(mod.id)}
                    />
                    <Button
                      variant="ghost"
                      size="sm"
                      className="min-h-touch"
                      data-mods-export={mod.id}
                      aria-label={t('settings.mods.exportAria', { name: mod.name })}
                      onClick={() => handleExport(mod)}
                    >
                      <Copy className="size-3.5" strokeWidth={1.75} aria-hidden />
                      <span className="text-xs">{copiedId === mod.id ? t('settings.mods.exported') : t('settings.mods.export')}</span>
                    </Button>
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      className="min-h-touch min-w-touch"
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

      <section className="flex flex-col gap-2 border-t border-border pt-4">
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
          <div>
            <Button size="sm" className="min-h-touch" data-mods-import-btn="" onClick={handleImport}>
              {t('settings.mods.importBtn')}
            </Button>
          </div>
        </div>
      </section>
    </div>
  );
}
