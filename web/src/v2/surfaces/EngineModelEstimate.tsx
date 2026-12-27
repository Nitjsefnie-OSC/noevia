import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { ChevronDown, ChevronRight } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { EngineAccessError, fetchModelEstimate } from '../data/engine-api';
import {
  estimateGib, KV_CHOICES, recommendEstimate, rowFor, verdictFor,
  type EstimateInputs, type EstimateVerdict,
} from '../data/model-estimate';
import { useT } from '../i18n';
import { formatCount } from '../i18n/format';
import '../i18n/engine';
import '../i18n/common';

const gib = (n: number) => `${formatCount(n, undefined, 2)} GiB`;

function verdictVariant(v: EstimateVerdict): 'success' | 'warning' | 'destructive' {
  if (v === 'fits') return 'success';
  if (v === 'tight') return 'warning';
  return 'destructive';
}

/** Server-backed "Will it fit?" VRAM/context memory estimate for an installed model (GET /api/models/estimate).
 *  Read-only and fetched only on demand when opened. Always labeled clearly as an estimate. */
export function EngineModelEstimate({ model, compact = false }: { model: string; compact?: boolean }) {
  const t = useT();
  const panelId = useId();
  const ctxId = useId();
  const kvId = useId();

  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [inputs, setInputs] = useState<EstimateInputs | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [ctx, setCtx] = useState<number>(0);
  const [kv, setKv] = useState<string>('q8_0');

  const reqRef = useRef(0);
  const panelRef = useRef<HTMLDivElement | null>(null);

  const load = useCallback(async () => {
    const mine = ++reqRef.current;
    setLoading(true);
    setError(null);
    setUnavailable(false);
    try {
      const data = await fetchModelEstimate(model);
      if (mine !== reqRef.current) return;
      if (data === null) {
        setInputs(null);
        setUnavailable(true);
      } else {
        setInputs(data);
        const startCtx = data.current.ctx && rowFor(data, data.current.ctx)
          ? rowFor(data, data.current.ctx)!.ctx
          : data.rows[0]?.ctx ?? 0;
        const startKv = data.current.kv && (KV_CHOICES as readonly string[]).includes(data.current.kv)
          ? data.current.kv
          : 'q8_0';
        setCtx(startCtx);
        setKv(startKv);
      }
    } catch (e) {
      if (mine !== reqRef.current) return;
      if (e instanceof EngineAccessError && (e.status === 401 || e.status === 403)) {
        setError(t('engine.est.forbidden'));
      } else {
        setError(t('engine.est.failed'));
      }
    } finally {
      if (mine === reqRef.current) setLoading(false);
    }
  }, [model, t]);

  // Reset if model changes.
  useEffect(() => {
    reqRef.current += 1;
    setOpen(false);
    setInputs(null);
    setUnavailable(false);
    setError(null);
    setLoading(false);
  }, [model]);

  const toggle = () => {
    const next = !open;
    setOpen(next);
    if (next && !inputs && !loading && !unavailable) {
      void load();
    }
  };

  useEffect(() => {
    if (!open || !inputs) return;
    panelRef.current?.scrollIntoView?.({ block: 'nearest' });
  }, [open, inputs]);

  const calc = useMemo(() => (inputs && ctx > 0 ? estimateGib(inputs, ctx, kv) : null), [inputs, ctx, kv]);
  const verdict = useMemo(
    () => (calc && inputs?.budgetGib != null ? verdictFor(calc.totalGib, inputs.budgetGib) : null),
    [calc, inputs],
  );
  const rec = useMemo(
    () => (inputs && inputs.budgetGib != null ? recommendEstimate(inputs, inputs.budgetGib) : null),
    [inputs],
  );

  return (
    <div className="flex min-w-0 flex-col gap-2" data-model-estimate={model}>
      <button
        type="button"
        data-estimate-toggle={model}
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        onClick={toggle}
        className={cn(
          'inline-flex min-h-touch items-center gap-1.5 self-start rounded-md text-xs font-medium text-fg-muted transition-colors duration-instant hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
          compact ? 'px-1' : 'bg-field px-2.5',
        )}
      >
        {open ? <ChevronDown className="size-3.5 shrink-0" aria-hidden /> : <ChevronRight className="size-3.5 shrink-0" aria-hidden />}
        <span>{t('engine.est.toggle')}</span>
      </button>

      {open && (
        <div ref={panelRef} id={panelId} data-estimate-panel={model} className="flex min-w-0 flex-col gap-2.5 rounded-lg bg-field/70 p-3 text-xs">
          <p data-estimate-disclaimer="" className="text-fg-subtle">{t('engine.est.disclaimer')}</p>

          {loading && <p role="status" className="text-fg-subtle">{t('engine.est.loading')}</p>}
          {unavailable && <p data-estimate-unavailable="" className="text-fg-muted">{t('engine.est.unavailable')}</p>}
          {error && (
            <div role="alert" className="flex flex-wrap items-center gap-2 text-danger">
              <span>{error}</span>
              <Button type="button" size="sm" variant="outline" className="min-h-touch" onClick={() => void load()}>{t('common.tryAgain')}</Button>
            </div>
          )}

          {inputs && (!inputs.chat || !inputs.sizeable || inputs.rows.length === 0) && (
            <p className="text-fg-muted">
              {!inputs.chat ? t('engine.est.notChat') : t('engine.est.noLayout')}
            </p>
          )}

          {inputs && inputs.chat && inputs.sizeable && inputs.rows.length > 0 && (
            <>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                <label htmlFor={ctxId} className="flex min-w-0 flex-col gap-1 text-fg-muted">
                  <span>{t('engine.est.ctxLabel')}</span>
                  <select
                    id={ctxId}
                    data-estimate-ctx=""
                    value={String(ctx)}
                    onChange={(e) => setCtx(Number(e.target.value))}
                    className="min-h-touch w-full rounded-md bg-bg px-2 text-xs text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand tabular-nums"
                  >
                    {inputs.rows.map((r) => (
                      <option key={r.ctx} value={String(r.ctx)}>
                        {t('engine.est.tokens', { n: formatCount(r.ctx, undefined, 0) })}
                      </option>
                    ))}
                  </select>
                </label>

                <label htmlFor={kvId} className="flex min-w-0 flex-col gap-1 text-fg-muted">
                  <span>{t('engine.est.kvLabel')}</span>
                  <select
                    id={kvId}
                    data-estimate-kv=""
                    value={kv}
                    onChange={(e) => setKv(e.target.value)}
                    className="min-h-touch w-full rounded-md bg-bg px-2 font-mono text-xs text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand"
                  >
                    {KV_CHOICES.map((k) => <option key={k} value={k}>{k}</option>)}
                  </select>
                </label>
              </div>

              {calc && (
                <div className="flex flex-col gap-1.5 rounded-md bg-bg p-2.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="font-medium tabular-nums text-fg" data-estimate-total="">
                      {inputs.budgetGib != null
                        ? t('engine.est.totalOfBudget', { total: gib(calc.totalGib), budget: gib(inputs.budgetGib) })
                        : t('engine.est.totalOnly', { total: gib(calc.totalGib) })}
                    </span>
                    {verdict && (
                      <Badge variant={verdictVariant(verdict)} data-estimate-verdict={verdict}>
                        {verdict === 'fits' ? t('engine.est.verdictFits') : verdict === 'tight' ? t('engine.est.verdictTight') : t('engine.est.verdictNo')}
                      </Badge>
                    )}
                  </div>
                  <p className="tabular-nums text-fg-subtle">
                    {t('engine.est.breakdown', {
                      weights: gib(inputs.modelGib),
                      kv: gib(calc.kvGib),
                      overhead: gib(calc.overheadGib),
                    })}
                  </p>
                </div>
              )}

              {rec && rec.kind === 'use' && inputs.budgetGib != null && (
                <p className="text-fg-muted" data-estimate-rec="">
                  {t(rec.verdict === 'tight' ? 'engine.est.recTight' : 'engine.est.recFits', {
                    ctx: formatCount(rec.ctx, undefined, 0),
                    kv: rec.kv,
                    total: gib(rec.totalGib),
                    budget: gib(inputs.budgetGib),
                  })}
                </p>
              )}
              {rec && rec.kind === 'smaller' && inputs.budgetGib != null && (
                <p className="text-fg-muted" data-estimate-rec="">
                  {t(rec.moe ? 'engine.est.recSmallerMoe' : 'engine.est.recSmaller', {
                    floor: gib(rec.floorGib),
                    budget: gib(inputs.budgetGib),
                  })}
                </p>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}
