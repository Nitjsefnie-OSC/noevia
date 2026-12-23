import { createContext, useContext } from 'react';
import type { Layout } from './layout-model';

export interface ShellState {
  isMobile: boolean;
  isTablet: boolean;
  inspectorOpen: boolean;
  setInspectorOpen: (open: boolean) => void;
  /** Opens Settings, on a category when one is named (e.g. 'Integrations'). */
  openSettings: (category?: string) => void;
  /** Closes Settings, for a link that leaves it for another place. */
  closeSettings?: () => void;
  /** Settings → Layout (modular rail order, workspace modules, density). */
  layout: Layout;
  setLayout: (l: Layout) => void;
  /** Whether the right-side Engine pop-out drawer (bottom sheet on phone) is open. */
  engineDrawerOpen?: boolean;
  setEngineDrawerOpen?: (open: boolean) => void;
  toggleEngineDrawer?: () => void;
  /** Phone: the current tab's menu, for the button in the page's bar. Unset on a computer and on a page without a menu. */
  phoneMenu?: { open: boolean; show: () => void };
}

export const ShellContext = createContext<ShellState | null>(null);

export function useShell(): ShellState {
  const ctx = useContext(ShellContext);
  if (!ctx) throw new Error('useShell must be used inside <AppShell>');
  return ctx;
}
