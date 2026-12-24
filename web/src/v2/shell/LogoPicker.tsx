import { NoeviaMark } from '../components/NoeviaMark';
import { LOGO_STYLES, chooseLogo, useLogoStyle } from '../lib/logo-style';
import { SettingCard, SettingRow } from './settings-ui';
import '../i18n/settings';
import { useT } from '../i18n';

/** Which logo the app wears: one row with the signs. Kept in this browser like the rest of the look. */
export function LogoPicker() {
  const t = useT();
  const chosen = useLogoStyle();
  return (
    <SettingCard>
      <SettingRow label={t('settings.logo.title')} hint={t('settings.logo.hint')}>
        <span role="group" aria-label={t('settings.logo.title')} className="logo-choice">
          {LOGO_STYLES.map((style) => {
            const name = t(`settings.logo.${style}`);
            return <button key={style} type="button" data-logo-choice={style} aria-pressed={chosen === style} aria-label={name} title={name} onClick={() => chooseLogo(style)}><NoeviaMark look={style} /></button>;
          })}
        </span>
      </SettingRow>
    </SettingCard>
  );
}
