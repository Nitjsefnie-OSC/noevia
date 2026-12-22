import { useEffect, useRef, useState } from 'react';
import { Check, RotateCcw, Sparkles, X } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Textarea } from '../components/ui/textarea';
import '../i18n/common';
import '../i18n/settings';
import { useT } from '../i18n';
import { formatList } from '../i18n/format';
import { describeLook, freeName, MAX_DESCRIPTION, readableLook, type DescribeProblem } from '../lib/described-look';
import { MAX_INSTALLED_MODS, modTokenKeys, type InstalledMod } from './mods';
import { CURATED_MODS, ModMiniPreview, Swatches } from './ModsPreview';
import { readScreenColors, type CustomColors } from './theme';

/** The page's colours now; where they cannot be read, the built-in black theme's. */
const colorsNow = (): CustomColors => {
  const { bg = '', surface = '', text = '', accent = '' } = CURATED_MODS[0].theme;
  return readScreenColors() ?? { bg, surface, text, accent };
};

/** "Describe a change": a look in the person's own words, shown before it is kept. Nothing changes until Keep. */
export function DescribeChange({ taken, onKeep }: { taken: readonly string[]; onKeep: (mod: InstalledMod) => void }) {
  const t = useT();
  const [text, setText] = useState('');
  const [working, setWorking] = useState(false);
  const [problem, setProblem] = useState<DescribeProblem | 'full' | null>(null);
  const [look, setLook] = useState<{ said: string; mod: InstalledMod; adjusted: boolean } | null>(null);
  const asking = useRef<AbortController | null>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  useEffect(() => () => asking.current?.abort(), []);

  const ask = async (words: string) => {
    const said = words.trim();
    if (!said || working) return;
    const mine = new AbortController();
    asking.current = mine;
    setWorking(true); setProblem(null); setLook(null);
    try {
      const current = colorsNow();
      const res = await describeLook(said, current, t('settings.mods.describe.defaultName'), mine.signal);
      if (mine.signal.aborted) return;
      if (!res.ok) setProblem(res.problem);
      else {
        const { theme, adjusted } = readableLook(res.mod.theme, current);
        setLook({ said, mod: { ...res.mod, theme }, adjusted });
      }
    } catch { /* cancelled */ } finally {
      if (asking.current === mine) { asking.current = null; setWorking(false); }
    }
  };
  const cancel = () => { asking.current?.abort(); asking.current = null; setWorking(false); field.current?.focus(); };
  const keep = () => {
    if (!look) return;
    // One more would push the oldest mod out, and Undo could not bring it back.
    if (taken.length >= MAX_INSTALLED_MODS) { setProblem('full'); return; }
    onKeep({ ...look.mod, name: freeName(look.mod.name, taken) });
    setLook(null); setText('');
  };

  return (
    <section data-mods-describe="" className="flex flex-col gap-2">
      <h3 className="text-sm font-medium text-fg"><label htmlFor="mods-describe-text">{t('settings.mods.describe.title')}</label></h3>
      <p id="mods-describe-hint" className="text-xs text-fg-subtle">{t('settings.mods.describe.hint')}</p>
      <form className="flex flex-col gap-2" onSubmit={(e) => { e.preventDefault(); void ask(text); }}>
        <Textarea
          ref={field}
          id="mods-describe-text"
          data-mods-describe-text=""
          aria-describedby="mods-describe-hint"
          value={text}
          maxLength={MAX_DESCRIPTION}
          placeholder={t('settings.mods.describe.placeholder')}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => { if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); void ask(text); } }}
          className="rounded-lg bg-field p-3 focus-visible:ring-2 focus-visible:ring-brand"
        />
        <div className="flex flex-wrap items-center gap-2">
          <Button type="submit" size="sm" className="min-h-touch" data-mods-describe-show="" disabled={working || !text.trim()}>
            <Sparkles strokeWidth={1.75} aria-hidden /> {t('settings.mods.describe.show')}
          </Button>
          {working && (
            <Button variant="ghost" size="sm" className="min-h-touch" data-mods-describe-cancel="" onClick={cancel}>{t('common.cancel')}</Button>
          )}
          <span role="status" data-mods-describe-status="" className="text-sm text-fg-muted">
            {working ? t('settings.mods.describe.working') : problem ? (problem === 'full' ? t('settings.mods.describe.full', { max: String(MAX_INSTALLED_MODS) }) : t(`settings.mods.describe.${problem}`)) : look ? <span className="sr-only">{t('settings.mods.previewHeading', { name: look.mod.name })}</span> : ''}
          </span>
        </div>
      </form>
      {look && (
        <section data-mods-described="" aria-label={t('settings.mods.previewTitle')} className="flex flex-col gap-3 rounded-lg bg-surface p-3">
          <div className="flex items-center justify-between gap-2">
            <h4 className="min-w-0 text-sm font-medium text-fg wrap-anywhere">{t('settings.mods.previewHeading', { name: look.mod.name })}</h4>
            <Swatches theme={look.mod.theme} />
          </div>
          <ModMiniPreview theme={look.mod.theme} />
          <p className="text-xs text-fg-muted">{t('settings.mods.describe.changes', { list: formatList(modTokenKeys(look.mod).map((k) => t(`settings.mods.describe.part.${k}`)), t.locale) })}</p>
          {look.adjusted && <p data-mods-described-adjusted="" className="text-xs text-fg-muted">{t('settings.mods.describe.adjusted')}</p>}
          <div className="flex flex-wrap items-center justify-end gap-2">
            <Button variant="ghost" size="sm" className="min-h-touch" data-mods-described-drop="" onClick={() => { setLook(null); field.current?.focus(); }}>
              <X strokeWidth={1.75} aria-hidden /> {t('settings.mods.describe.dontKeep')}
            </Button>
            <Button variant="outline" size="sm" className="min-h-touch" data-mods-described-again="" onClick={() => void ask(look.said)}>
              <RotateCcw strokeWidth={1.75} aria-hidden /> {t('common.tryAgain')}
            </Button>
            <Button size="sm" className="min-h-touch" data-mods-described-keep="" onClick={keep}>
              <Check strokeWidth={1.75} aria-hidden /> {t('settings.mods.describe.keep')}
            </Button>
          </div>
        </section>
      )}
    </section>
  );
}
