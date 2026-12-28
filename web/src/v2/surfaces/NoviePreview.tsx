// "Preview" beside a page or a drawing Novie wrote in her answer: drawn behind the wall (lib/wall.ts), large, with her words about it left where they are.
// Scripts stay off until he presses for this one preview; then the frame is the server's own empty page (novie_tab.rs, `stage`), and nothing more is allowed than that.
import { useEffect, useRef, useState } from 'react';
import { Eye, Play } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { asPicture, drawable, walled, type Drawable } from '../lib/wall';
import '../i18n/novie';
import { useT } from '../i18n';

const STAGE = '/api/novie-tab/stage';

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

function Page({ code }: { code: string }) {
  const t = useT();
  const [runs, setRuns] = useState(false);
  const scripts = /<script|\son[a-z]+\s*=/i.test(code);
  return (
    <>
      {runs ? <Stage code={code} /> : <iframe title={t('novie.preview.title')} srcDoc={walled(code)} sandbox="" referrerPolicy="no-referrer" className="nt-stage" />}
      {scripts && (
        <div className="flex flex-wrap items-center gap-3">
          {runs ? <p role="status" className="text-sm text-fg-muted">{t('novie.preview.running')}</p> : (
            <><Button type="button" variant="secondary" className="pointer-coarse:min-h-touch" data-novie-run="" onClick={() => setRuns(true)}><Play aria-hidden /> {t('novie.preview.run')}</Button>
              <p className="min-w-0 flex-1 text-xs text-fg-muted">{t('novie.preview.runNote')}</p></>
          )}
        </div>
      )}
    </>
  );
}

/** Her page goes in once, when the empty page says that it is there. A frame that loads anything after that has left the wall's page: it is taken away. */
function Stage({ code }: { code: string }) {
  const t = useT();
  const frame = useRef<HTMLIFrameElement>(null), given = useRef(false), loads = useRef(0);
  const [gone, setGone] = useState(false);
  useEffect(() => {
    const hear = (e: MessageEvent) => {
      const to = frame.current?.contentWindow;
      if (!to || e.source !== to || e.data !== 'stage' || given.current) return;
      given.current = true;
      to.postMessage({ html: walled(code).replace(POLICY_TAG, '') }, '*'); // its origin is its own; only this very window gets it
    };
    window.addEventListener('message', hear);
    return () => window.removeEventListener('message', hear);
  }, [code]);
  if (gone) return <p role="alert" className="text-sm text-fg-muted">{t('novie.preview.left')}</p>;
  return <iframe ref={frame} title={t('novie.preview.title')} src={STAGE} sandbox="allow-scripts" referrerPolicy="no-referrer" className="nt-stage" onLoad={() => { loads.current += 1; if (loads.current > 2) setGone(true); }} />;
}
/** The server's page has the policy in its header, with scripts; the tag for the quiet preview would forbid them again. */
const POLICY_TAG = /<meta http-equiv="Content-Security-Policy"[^>]*>/;
