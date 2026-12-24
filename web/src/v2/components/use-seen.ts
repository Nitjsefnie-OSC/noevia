import { useEffect, useState, type RefObject } from 'react';

/** Whether the end of the action `id` has been in view, wherever it stands and scrolls: not known in the first moment, then `below` or `seen`. Without a way to tell it
 *  stays `below`. */
export function useSeen(id: string, end: RefObject<HTMLElement | null>, split = false): 'unknown' | 'below' | 'seen' {
  const [seen, setSeen] = useState('');
  const [below, setBelow] = useState('');
  useEffect(() => {
    if (!id || seen === id || !end.current) return undefined;
    if (typeof IntersectionObserver === 'undefined') { setBelow(id); return undefined; }
    const look = new IntersectionObserver((found) => { if (found.some((f) => f.isIntersecting)) setSeen(id); else setBelow(id); });
    look.observe(end.current);
    return () => look.disconnect();
  }, [id, seen, end, split]);
  return id && seen === id ? 'seen' : below === id ? 'below' : 'unknown';
}
