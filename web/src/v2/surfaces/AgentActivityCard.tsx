import { useEffect, useMemo, useRef, useState } from 'react';
import { Download, Share2 } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { cn } from '../lib/utils';
import { buildActivitySummary, type ActivitySummary } from '../lib/agent-activity-model';
import '../i18n/agents';
import '../i18n/common';
import { useT } from '../i18n';

const HEAT_CELLS = ['bg-field', 'bg-brand/25', 'bg-brand/50', 'bg-brand/75', 'bg-brand'] as const;
const hex = (code: string) => `#${code}`;

type TimestampedItem = { id?: string; createdAt?: number };

function drawActivityCanvas(
  canvas: HTMLCanvasElement,
  summary: ActivitySummary,
  opts: { dark: boolean; title: string; subtitle: string; footer: string; stats: readonly [string, string][] },
) {
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  const W = 960;
  const H = 500;
  canvas.width = W;
  canvas.height = H;
  const bg = opts.dark ? hex('000000') : hex('faf9f5');
  const fg = opts.dark ? hex('f0efec') : hex('1f1e1b');
  const sub = opts.dark ? hex('8f8d86') : hex('6b6962');
  const acc = opts.dark ? hex('d97a8b') : hex('8a2a3b');
  const empty = opts.dark ? hex('161616') : hex('ecebe5');

  ctx.fillStyle = bg;
  ctx.fillRect(0, 0, W, H);

  ctx.fillStyle = fg;
  ctx.font = '600 28px system-ui, -apple-system, sans-serif';
  ctx.fillText(opts.title, 48, 68);

  ctx.fillStyle = sub;
  ctx.font = '500 18px system-ui, -apple-system, sans-serif';
  ctx.fillText(opts.subtitle, 48, 100);

  opts.stats.forEach(([value, label], idx) => {
    const x = 48 + idx * 215;
    ctx.fillStyle = fg;
    ctx.font = '600 32px system-ui, -apple-system, sans-serif';
    ctx.fillText(value, x, 176);
    ctx.fillStyle = sub;
    ctx.font = '500 15px system-ui, -apple-system, sans-serif';
    ctx.fillText(label, x, 202);
  });

  const cell = 20;
  const gap = 6;
  const x0 = 48;
  const y0 = 248;
  const alphas = [1, 0.3, 0.55, 0.78, 1];
  summary.days.forEach((d, idx) => {
    const col = Math.floor(idx / 7);
    const row = idx % 7;
    ctx.globalAlpha = alphas[d.level];
    ctx.fillStyle = d.level === 0 ? empty : acc;
    ctx.fillRect(x0 + col * (cell + gap), y0 + row * (cell + gap), cell, cell);
  });
  ctx.globalAlpha = 1;

  ctx.fillStyle = sub;
  ctx.font = '500 14px system-ui, -apple-system, sans-serif';
  ctx.fillText(opts.footer, 48, H - 28);
  ctx.font = '600 16px system-ui, -apple-system, sans-serif';
  ctx.fillText('noevia', W - 110, H - 28);
}

/** Compact warm activity overview on #/agents/feed built strictly from loaded runs/feed dates, with explicit offline Share PNG. */
export function AgentActivityCard({
  feed,
  runs,
}: {
  feed: readonly TimestampedItem[];
  runs: readonly TimestampedItem[];
}) {
  const t = useT();
  const [shareOpen, setShareOpen] = useState(false);
  const [darkCard, setDarkCard] = useState(true);
  const [savedNote, setSavedNote] = useState(false);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  const summary = useMemo(() => {
    const seen = new Set<string>();
    const timestamps: number[] = [];
    for (const item of feed) {
      if (typeof item.createdAt !== 'number') continue;
      const k = item.id ? `f:${item.id}` : `f:${timestamps.length}`;
      if (!seen.has(k)) { seen.add(k); timestamps.push(item.createdAt); }
    }
    for (const item of runs) {
      if (typeof item.createdAt !== 'number') continue;
      const k = item.id ? `r:${item.id}` : `r:${timestamps.length}`;
      if (!seen.has(k)) { seen.add(k); timestamps.push(item.createdAt); }
    }
    return buildActivitySummary(timestamps, Date.now(), 12);
  }, [feed, runs]);

  const stats = useMemo((): readonly [string, string][] => [
    [String(summary.totalEvents), t('agents.activity.loadedCount')],
    [String(summary.activeDays), t('agents.activity.activeDays')],
    [t.plural('agents.activity.days', summary.currentStreak), t('agents.activity.currentStreak')],
    [t.plural('agents.activity.days', summary.longestStreak), t('agents.activity.longestStreak')],
  ], [summary, t]);

  useEffect(() => {
    if (!shareOpen || !canvasRef.current) return;
    drawActivityCanvas(canvasRef.current, summary, {
      dark: darkCard,
      title: t('agents.activity.title'),
      subtitle: t('agents.activity.period'),
      footer: t('agents.activity.sharePrivacy'),
      stats,
    });
  }, [shareOpen, darkCard, summary, stats, t]);

  const handleDownload = () => {
    const c = canvasRef.current;
    if (!c) return;
    try {
      const url = c.toDataURL('image/png');
      const a = document.createElement('a');
      a.href = url;
      a.download = 'noevia-activity.png';
      document.body.appendChild(a);
      a.click();
      a.remove();
      setSavedNote(true);
    } catch {
      /* canvas export unavailable */
    }
  };

  const columns = useMemo(() => {
    const out: typeof summary.days[] = [];
    for (let w = 0; w < summary.weeks; w++) {
      out.push(summary.days.slice(w * 7, w * 7 + 7));
    }
    return out;
  }, [summary]);

  return (
    <section
      data-agent-activity=""
      aria-label={t('agents.activity.title')}
      className="flex flex-col gap-3 rounded-lg bg-surface p-3"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <h2 className="text-sm font-medium text-fg">{t('agents.activity.title')}</h2>
          <p className="text-xs text-fg-subtle">{t('agents.activity.period')}</p>
        </div>
        {summary.totalEvents > 0 && (
          <Button
            variant="ghost"
            size="sm"
            className="min-h-touch"
            data-activity-share-open=""
            onClick={() => { setSavedNote(false); setShareOpen(true); }}
          >
            <Share2 className="size-4" strokeWidth={1.75} aria-hidden />
            {t('agents.activity.share')}
          </Button>
        )}
      </div>

      {summary.totalEvents === 0 ? (
        <p data-agent-activity-empty="" className="text-xs text-fg-subtle">
          {t('agents.activity.empty')}
        </p>
      ) : (
        <>
          <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
            {stats.map(([val, label]) => (
              <div key={label} className="min-w-0">
                <dt className="text-xs text-fg-subtle">{label}</dt>
                <dd className="truncate text-base font-medium text-fg tabular-nums">{val}</dd>
              </div>
            ))}
          </dl>

          <div className="flex flex-col gap-1.5">
            <div
              data-agent-activity-grid=""
              role="img"
              aria-label={t('agents.activity.gridAria', {
                total: summary.totalEvents,
                days: summary.activeDays,
                peak: summary.peakDay ? `${summary.peakDay.count} (${summary.peakDay.day})` : '0',
              })}
              className="flex gap-1 overflow-x-auto"
            >
              {columns.map((col, w) => (
                <div key={w} className="flex flex-col gap-1">
                  {col.map((cell) => (
                    <span
                      key={cell.day}
                      title={`${cell.day}: ${cell.count}`}
                      className={cn('size-3 rounded-sm', HEAT_CELLS[cell.level])}
                    />
                  ))}
                </div>
              ))}
            </div>
            <div className="flex items-center justify-between gap-2 text-xs text-fg-subtle">
              <span>
                {summary.peakDay
                  ? t('agents.activity.peakNote', { count: summary.peakDay.count, day: summary.peakDay.day })
                  : t('agents.activity.period')}
              </span>
              <span className="flex items-center gap-1" aria-hidden>
                <span>{t('agents.activity.less')}</span>
                {HEAT_CELLS.map((cls, i) => <span key={i} className={cn('size-2.5 rounded-sm', cls)} />)}
                <span>{t('agents.activity.more')}</span>
              </span>
            </div>
          </div>
        </>
      )}

      <Dialog open={shareOpen} onOpenChange={setShareOpen}>
        <DialogContent className="max-w-lg" data-activity-share-dialog="">
          <DialogHeader>
            <DialogTitle>{t('agents.activity.shareTitle')}</DialogTitle>
          </DialogHeader>
          <div className="flex flex-col gap-3">
            <canvas
              ref={canvasRef}
              data-activity-share-canvas=""
              aria-label={t('agents.activity.shareCanvasAria')}
              className="w-full rounded-md bg-bg"
            />
            <p className="text-xs text-fg-subtle">{t('agents.activity.sharePrivacy')}</p>
            {savedNote && (
              <p role="status" className="text-xs text-fg-muted">{t('agents.activity.shareSaved')}</p>
            )}
            <div className="flex flex-wrap items-center justify-between gap-2">
              <Button
                variant="ghost"
                size="sm"
                className="min-h-touch"
                data-activity-share-theme=""
                onClick={() => setDarkCard((d) => !d)}
              >
                {darkCard ? t('agents.activity.shareLight') : t('agents.activity.shareDark')}
              </Button>
              <Button
                size="sm"
                className="min-h-touch"
                data-activity-share-download=""
                onClick={handleDownload}
              >
                <Download className="size-4" strokeWidth={1.75} aria-hidden />
                {t('agents.activity.shareDownload')}
              </Button>
            </div>
          </div>
        </DialogContent>
      </Dialog>
    </section>
  );
}
