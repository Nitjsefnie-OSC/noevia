/**
 * Pure windowing math and scroll-target helpers for virtualizing the sidebar
 * All chats list (#4201). Keeps DOM node counts bounded regardless of total
 * chat history size while preserving keyboard navigation, scroll-to-active,
 * and scroll position on navigation across desktop (.side-scroll) and phone
 * (.phone-menu-scroll) containers.
 */

export const VIRTUAL_CHAT_THRESHOLD = 40;
export const DESKTOP_ROW_HEIGHT = 32;
export const MOBILE_ROW_HEIGHT = 44;
export const DEFAULT_OVERSCAN = 8;

export interface VirtualWindowArgs {
  totalCount: number;
  rowHeight: number;
  scrollTop: number;
  listTop: number;
  viewportHeight: number;
  overscan?: number;
}

export interface VirtualWindow {
  start: number;
  end: number;
  topPad: number;
  bottomPad: number;
  totalHeight: number;
}

export function computeVirtualWindow(args: VirtualWindowArgs): VirtualWindow {
  const totalCount = Math.max(0, Math.floor(args.totalCount));
  const rowHeight = Number.isFinite(args.rowHeight) && args.rowHeight >= 16 ? args.rowHeight : DESKTOP_ROW_HEIGHT;
  const totalHeight = totalCount * rowHeight;
  if (totalCount === 0) {
    return { start: 0, end: 0, topPad: 0, bottomPad: 0, totalHeight: 0 };
  }
  const viewportHeight = Number.isFinite(args.viewportHeight) && args.viewportHeight > 0 ? args.viewportHeight : 600;
  const scrollTop = Number.isFinite(args.scrollTop) ? Math.max(0, args.scrollTop) : 0;
  const listTop = Number.isFinite(args.listTop) ? Math.max(0, args.listTop) : 0;
  const overscan = Math.max(2, Math.floor(args.overscan ?? DEFAULT_OVERSCAN));

  const relStart = scrollTop - listTop;
  const relEnd = scrollTop + viewportHeight - listTop;
  let start = Math.floor(relStart / rowHeight) - overscan;
  let end = Math.ceil(relEnd / rowHeight) + overscan;

  // Keep an edge slice mounted when the list starts below the current fold
  // (e.g., phone More drawer below the app tiles) or ends above it.
  const minEdge = Math.min(totalCount, Math.max(overscan, 8));
  if (relEnd <= 0) {
    start = 0;
    end = minEdge;
  } else if (relStart >= totalHeight) {
    start = Math.max(0, totalCount - minEdge);
    end = totalCount;
  } else {
    start = Math.max(0, Math.min(totalCount, start));
    end = Math.max(start, Math.min(totalCount, end));
  }

  return {
    start,
    end,
    topPad: start * rowHeight,
    bottomPad: Math.max(0, totalCount - end) * rowHeight,
    totalHeight,
  };
}

export interface ScrollTargetArgs {
  index: number;
  totalCount: number;
  rowHeight: number;
  scrollTop: number;
  listTop: number;
  viewportHeight: number;
  align?: 'nearest' | 'center';
  stickyTopOffset?: number;
}

/**
 * Returns the new scrollTop needed to bring `index` into view, or `null` when
 * the row is already fully visible (so clicking a visible row or arrowing
 * inside the viewport preserves scroll position without jitter).
 */
export function computeScrollTargetForIndex(args: ScrollTargetArgs): number | null {
  const totalCount = Math.max(0, Math.floor(args.totalCount));
  if (totalCount === 0 || args.index < 0 || args.index >= totalCount) return null;
  const rowHeight = Number.isFinite(args.rowHeight) && args.rowHeight >= 16 ? args.rowHeight : DESKTOP_ROW_HEIGHT;
  const viewportHeight = Number.isFinite(args.viewportHeight) && args.viewportHeight > 0 ? args.viewportHeight : 600;
  const scrollTop = Number.isFinite(args.scrollTop) ? Math.max(0, args.scrollTop) : 0;
  const listTop = Number.isFinite(args.listTop) ? Math.max(0, args.listTop) : 0;
  const stickyTop = Number.isFinite(args.stickyTopOffset) ? Math.max(0, args.stickyTopOffset ?? 0) : 0;

  const rowTop = listTop + args.index * rowHeight;
  const rowBottom = rowTop + rowHeight;
  const visibleTop = scrollTop + stickyTop;
  const visibleBottom = scrollTop + viewportHeight;

  if (rowTop >= visibleTop && rowBottom <= visibleBottom) {
    return null;
  }
  if (args.align === 'center') {
    const usableHeight = Math.max(rowHeight, viewportHeight - stickyTop);
    return Math.max(0, Math.round(rowTop - stickyTop - (usableHeight - rowHeight) / 2));
  }
  if (rowTop < visibleTop) {
    return Math.max(0, Math.round(rowTop - stickyTop));
  }
  return Math.max(0, Math.round(rowBottom - viewportHeight));
}

export function nextVirtualFocusIndex(args: {
  key: string;
  currentIndex: number;
  totalCount: number;
  pageSize?: number;
}): number | null {
  const total = Math.max(0, Math.floor(args.totalCount));
  if (total === 0) return null;
  const cur = Math.max(0, Math.min(total - 1, args.currentIndex));
  const page = Math.max(1, Math.floor(args.pageSize ?? 10));
  switch (args.key) {
    case 'ArrowDown': return Math.min(total - 1, cur + 1);
    case 'ArrowUp': return Math.max(0, cur - 1);
    case 'Home': return 0;
    case 'End': return total - 1;
    case 'PageDown': return Math.min(total - 1, cur + page);
    case 'PageUp': return Math.max(0, cur - page);
    default: return null;
  }
}

export function findScrollParent(el: HTMLElement | null): HTMLElement | null {
  if (!el) return null;
  const known = el.closest<HTMLElement>('.side-scroll, .phone-menu-scroll');
  if (known) return known;
  let cur = el.parentElement;
  while (cur) {
    const oy = typeof window !== 'undefined' ? window.getComputedStyle(cur).overflowY : '';
    if (oy === 'auto' || oy === 'scroll' || oy === 'overlay') return cur;
    cur = cur.parentElement;
  }
  return null;
}
