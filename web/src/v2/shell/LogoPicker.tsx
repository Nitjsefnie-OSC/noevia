import { NoeviaMark } from '../components/NoeviaMark';
import { LOGO_STYLES, chooseLogo, useLogoStyle } from '../lib/logo-style';
import '../i18n/settings';
import { useT } from '../i18n';

/** Which logo the app wears: one row with the signs. Kept in this browser like the rest of the look. */
export function LogoPicker() {
  const t = useT();
  const chosen = useLogoStyle();
  return (
    <div>
      <div className="ap-line">
        <span className="min-w-0 flex-1">{t('settings.logo.title')}</span>
        <span role="group" aria-label={t('settings.logo.title')} className="logo-choice">
          {LOGO_STYLES.map((style) => {
            const name = t(`settings.logo.${style}`);
            return <button key={style} type="button" data-logo-choice={style} aria-pressed={chosen === style} aria-label={name} title={name} onClick={() => chooseLogo(style)}><NoeviaMark look={style} /></button>;
          })}
        </span>
      </div>
      <p className="text-sm text-fg-muted">{t('settings.logo.hint')}</p>
    </div>
  );
}
