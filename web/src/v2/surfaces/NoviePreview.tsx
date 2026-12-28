// "Preview" beside a page or a drawing Novie wrote in her answer: drawn behind the wall (lib/wall.ts), large, with her words about it left where they are.
// Her scripts never run in it.
import { useMemo, useState } from 'react';
import { Eye } from 'lucide-react';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { asPicture, drawable, walled, type Drawable } from '../lib/wall';
import '../i18n/novie';
import { useT } from '../i18n';

export const previewTool = (code: string, lang: string) => { const as = drawable(code, lang); return as && <NoviePreview code={code} as={as} />; };

export function NoviePreview({ code, as }: { code: string; as: Drawable }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" data-novie-preview={as} onClick={() => setOpen(true)}><Eye aria-hidden className="inline size-3.5" /> {t('novie.preview.open')}</button>
      <Dialog open={open} onOpenChange={setOpen}>
        {open && (
          <DialogContent data-novie-previewed={as} className="sm:max-w-5xl">
            <DialogHeader><DialogTitle>{t('novie.preview.title')}</DialogTitle><DialogDescription>{t('novie.preview.walled')}</DialogDescription></DialogHeader>
            {as === 'drawing' ? <Drawing code={code} /> : <Page code={code} />}
          </DialogContent>
        )}
      </Dialog>
    </>
  );
}

function Drawing({ code }: { code: string }) {
  const t = useT();
  const [bad, setBad] = useState(false);
  if (bad) return <p role="alert" className="text-sm text-fg-muted">{t('novie.preview.bad')}</p>;
  return <img src={asPicture(code)} alt={t('novie.preview.title')} className="nt-stage nt-drawing" onError={() => setBad(true)} />;
}

/** Scripts never run here: a browser lets them out of a frame in ways no policy closes yet (Security, Dec 28). It says so where a page has some. */
function Page({ code }: { code: string }) {
  const t = useT();
  const page = useMemo(() => walled(code), [code]);
  return (
    <>
      {/<script|\son[a-z]+\s*=/i.test(code) && <p data-novie-still="" className="text-sm text-fg-muted">{t('novie.preview.still')}</p>}
      <iframe title={t('novie.preview.title')} srcDoc={page} sandbox="" referrerPolicy="no-referrer" className="nt-stage" />
    </>
  );
}
