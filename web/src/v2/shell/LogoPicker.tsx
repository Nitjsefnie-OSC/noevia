import { NoeviaMark } from '../components/NoeviaMark';
import { LOGO_STYLES, chooseLogo, useLogoStyle } from '../lib/logo-style';
import '../i18n/settings';
import { useT } from '../i18n';

/** Which logo the app wears, kept in this browser like the rest of the look. */
export function LogoPicker() {
  const t = useT();
  const chosen = useLogoStyle();
  return (
    <section className="flex flex-col gap-3">
      <div>
        <h3 className="h2">{t('settings.logo.title')}</h3>
        <p className="help">{t('settings.logo.hint')}</p>
      </div>
      <div role="group" aria-label={t('settings.logo.title')} className="tiles logo-tiles">
        {LOGO_STYLES.map((style) => (
          <button key={style} type="button" data-logo-choice={style} aria-pressed={chosen === style} onClick={() => chooseLogo(style)} className="tile">
            <NoeviaMark look={style} />
            {t(`settings.logo.${style}`)}
          </button>
        ))}
      </div>
    </section>
  );
}
