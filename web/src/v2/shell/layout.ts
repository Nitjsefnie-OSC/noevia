import { useCallback, useEffect, useMemo, useState } from 'react';
import { usePref } from '../lib/persist';
import {
  DEFAULT_LAYOUT,
  EMPTY_HISTORY,
  deleteNamedLayout,
  normalizeLayout,
  normalizeSavedLayouts,
  pushHistory,
  redoHistory,
  saveNamedLayout,
  undoHistory,
  type Layout,
  type LayoutHistory,
  type SavedLayout,
} from './layout-model';

export * from './layout-model';

/** The modular layout, persisted per device; density applies as [data-density] on :root (tokens.css). */
export function useLayout(): {
  layout: Layout;
  setLayout: (l: Layout) => void;
  canUndo: boolean;
  canRedo: boolean;
  undo: () => void;
  redo: () => void;
  savedLayouts: SavedLayout[];
  saveLayout: (name: string) => void;
  applySavedLayout: (id: string) => void;
  deleteSavedLayout: (id: string) => void;
} {
  const [stored, setStored] = usePref<Layout>('layout', DEFAULT_LAYOUT);
  const [storedSaved, setStoredSaved] = usePref<SavedLayout[]>('savedLayouts', []);
  const layout = useMemo(() => normalizeLayout(stored), [stored]);
  const savedLayouts = useMemo(() => normalizeSavedLayouts(storedSaved), [storedSaved]);
  const [hist, setHist] = useState<LayoutHistory>(EMPTY_HISTORY);

  useEffect(() => {
    const ds = document.documentElement.dataset;
    if (layout.density === 'compact') ds.density = 'compact'; else delete ds.density;
  }, [layout.density]);

  const setLayout = useCallback((next: Layout) => {
    setHist((h) => pushHistory(h, layout));
    setStored(normalizeLayout(next));
  }, [layout, setStored]);

  const undo = useCallback(() => {
    const res = undoHistory(hist, layout);
    if (!res) return;
    setHist(res.hist);
    setStored(res.next);
  }, [hist, layout, setStored]);

  const redo = useCallback(() => {
    const res = redoHistory(hist, layout);
    if (!res) return;
    setHist(res.hist);
    setStored(res.next);
  }, [hist, layout, setStored]);

  const saveLayout = useCallback((name: string) => {
    setStoredSaved(saveNamedLayout(savedLayouts, name, layout));
  }, [savedLayouts, layout, setStoredSaved]);

  const applySavedLayout = useCallback((id: string) => {
    const found = savedLayouts.find((s) => s.id === id);
    if (!found) return;
    setHist((h) => pushHistory(h, layout));
    setStored(normalizeLayout(found.layout));
  }, [savedLayouts, layout, setStored]);

  const deleteSavedLayout = useCallback((id: string) => {
    setStoredSaved(deleteNamedLayout(savedLayouts, id));
  }, [savedLayouts, setStoredSaved]);

  return {
    layout,
    setLayout,
    canUndo: hist.undo.length > 0,
    canRedo: hist.redo.length > 0,
    undo,
    redo,
    savedLayouts,
    saveLayout,
    applySavedLayout,
    deleteSavedLayout,
  };
}

export { applyLayoutPreset } from './layout-model';
