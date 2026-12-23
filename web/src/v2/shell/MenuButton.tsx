import { useContext } from 'react';
import { useT } from '../i18n';
import { ShellContext } from './shell-context';
import '../i18n/shell';

/** The button in a phone page's bar that brings the menu in. Nothing on a computer, and nothing on a page without a menu. */
export function MenuButton() {
  const t = useT();
  const menu = useContext(ShellContext)?.phoneMenu;
  if (!menu) return null;
  return (
    <button type="button" className="icon-btn" data-menu-button="" aria-label={t('shell.menu.open')} aria-haspopup="dialog" aria-expanded={menu.open} onClick={menu.show}>
      <svg className="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M4 12h11M4 17h16" /></svg>
    </button>
  );
}
