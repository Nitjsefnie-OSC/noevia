// Pictures in his talk with Novie: small in the talk, large at a press, and to keep. They come from this app's own address (server: novie_tab.rs, `picture`), which
// hands out PNG, JPEG, WebP and GIF, told by their first bytes, and nothing else: no address of hers is ever loaded, and no drawing that could run anything.
import { useEffect, useRef, useState } from 'react';
import { Download } from 'lucide-react';
import type { Shown } from '../data/novie-tab';
import { buttonVariants } from '../components/ui/button';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '../components/ui/dialog';
import '../i18n/novie';
import { useT } from '../i18n';

const from = (picture: string) => `/api/novie-tab/picture?picture=${encodeURIComponent(picture)}`;
const ENDING: Record<Shown['type'], string> = { 'image/png': 'png', 'image/jpeg': 'jpg', 'image/webp': 'webp', 'image/gif': 'gif' };

export function NoviePictures({ shown, his, line, at, gone }: { shown: Shown[]; his: boolean; /** His whole message, when there is no word with it: the talk keeps its place by it. */ line?: string; /** When it was said: the name of a saved picture. */ at: string; gone: (picture: string) => Promise<void> }) {
  const t = useT();
  const [large, setLarge] = useState<number | null>(null);
  const open = large === null ? null : shown[large] ?? null, name = t(his ? 'novie.picture.his' : 'novie.picture.hers');
  const saveAs = (p: Shown, i: number) => `novie-${at.slice(0, 10)}${shown.length > 1 ? `-${i + 1}` : ''}.${ENDING[p.type]}`;
  return (
    <div className="nt-pictures" data-novie-pictures="" data-line={line} data-his={his ? '' : undefined}>
      {shown.map((p, i) => <One key={p.picture} picture={p.picture} name={shown.length > 1 ? t('novie.picture.nth', { name, n: String(i + 1), of: String(shown.length) }) : name} gone={gone} onOpen={() => setLarge(i)} />)}
      <Dialog open={!!open} onOpenChange={(o) => { if (!o) setLarge(null); }}>
        {open && (
          <DialogContent aria-describedby={undefined} data-novie-large="" className="sm:max-w-4xl">
            <DialogHeader><DialogTitle>{name}</DialogTitle></DialogHeader>
            <img src={from(open.picture)} alt={name} className="nt-large" />
            <a href={from(open.picture)} download={saveAs(open, large!)} className={buttonVariants({ variant: 'secondary' })}><Download aria-hidden className="size-4" /> {t('novie.picture.save')}</a>
          </DialogContent>
        )}
      </Dialog>
    </div>
  );
}

/** One that can't be fetched is asked for once more, after a look at the history; then it is said that it was there. */
function One({ picture, name, gone, onOpen }: { picture: string; name: string; gone: (picture: string) => Promise<void>; onOpen: () => void }) {
  const t = useT();
  const [tries, setTries] = useState(0);
  const here = useRef(true);
  useEffect(() => { here.current = true; return () => { here.current = false; }; }, []);
  if (tries > 1) return <p className="nt-over" data-novie-picture="gone">{t('novie.picture.gone')}</p>;
  const missing = () => { if (tries) { setTries(2); return; } void gone(picture).finally(() => { if (here.current) setTries(1); }); };
  return (
    <button type="button" className="nt-picture" data-novie-picture="" aria-label={t('novie.picture.open', { name })} onClick={onOpen}>
      <img key={tries} src={from(picture)} loading="lazy" decoding="async" alt="" onError={missing} />
    </button>
  );
}
