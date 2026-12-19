/** A pinned heading covers the top of the dialog or sheet that scrolls under it: tell the scroller, so a field reached with Shift+Tab (or a jump)
 *  lands below the heading and not behind it (WCAG 2.4.11). A ref for the heading; the returned function undoes it. */
export function pinnedHeading(node: HTMLElement | null) {
  const scroller = node?.closest<HTMLElement>('[data-slot="dialog-content"], [data-slot="sheet-content"]');
  if (!node || !scroller) return undefined;
  const set = () => {
    const style = getComputedStyle(node);
    // Where the heading sticks: its own offset, counted from inside the scroller's padding.
    const covered = style.position === 'sticky' ? (parseFloat(getComputedStyle(scroller).paddingTop) || 0) + (parseFloat(style.top) || 0) + node.offsetHeight : 0;
    scroller.style.scrollPaddingTop = covered > 0 ? `${covered}px` : '';
  };
  set();
  const watch = typeof ResizeObserver === 'function' ? new ResizeObserver(set) : null;
  watch?.observe(node);
  return () => { watch?.disconnect(); scroller.style.scrollPaddingTop = ''; };
}
