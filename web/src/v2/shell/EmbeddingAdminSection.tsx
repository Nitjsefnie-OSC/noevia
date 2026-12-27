// Settings > Engine > Embedding model (admin only, Piece C #10).
// Always read-only: shows the active embedding model, whether it answers, Refresh, and one plain
// sentence explaining why it cannot be changed here. Never issues POST /api/embedding.

import { useCallback, useContext, useEffect, useRef, useState } from 'react';
import { RefreshCw } from 'lucide-react';
import { fetchAssignments, type ServiceAssignment } from '../../shared/models/assignments';
import { modelDisplayName } from '../../shared/model-display-name';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import {
  diarySharesEmbeddingAddress, embeddingErrorKey, fetchEmbeddingStatus,
  type EmbeddingAdminStatus,
} from '../data/admin-services-api';
import { SessionContext } from '../data/session';
import { useT, type V2Key } from '../i18n';
import '../i18n/common';
import '../i18n/settings';
import { Section } from './settings-ui';

interface LoadedEmbedding {
  status: EmbeddingAdminStatus;
  assignment: ServiceAssignment | undefined;
}

export function EmbeddingAdminSection() {
  const session = useContext(SessionContext);
  if (!session || session.user.role !== 'admin') return null;
  return <EmbeddingAdminBody />;
}

function stateBadge(
  status: EmbeddingAdminStatus,
  assignment: ServiceAssignment | undefined,
): { key: V2Key; variant: 'default' | 'success' | 'brand' | 'destructive' | 'outline' | 'warning' } {
  const managedOff = status.service?.managed && !status.service.enabled;
  if (status.projects.damaged) return { key: 'settings.embed.stateDamaged', variant: 'destructive' };
  if (status.service?.stale) return { key: 'settings.embed.stateNotAnswering', variant: 'warning' };
  if (managedOff || assignment?.state === 'off') return { key: 'settings.embed.stateOff', variant: 'outline' };
  if (assignment?.state === 'missing') return { key: 'settings.embed.stateMissing', variant: 'warning' };
  if (assignment?.state === 'unloaded') return { key: 'settings.embed.stateUnloaded', variant: 'outline' };
  return { key: 'settings.embed.stateAnswering', variant: 'success' };
}

function EmbeddingAdminBody() {
  const t = useT();
  const [loaded, setLoaded] = useState<LoadedEmbedding | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [loadError, setLoadError] = useState<unknown>(null);
  const [refreshError, setRefreshError] = useState<unknown>(null);
  const mountedRef = useRef(true);
  const reqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; };
  }, []);

  const load = useCallback(async (showLoading = false) => {
    const seq = ++reqRef.current;
    if (showLoading) setLoading(true);
    setRefreshing(true);
    setRefreshError(null);
    try {
      const [status, assign] = await Promise.all([
        fetchEmbeddingStatus(),
        fetchAssignments().catch(() => null),
      ]);
      if (!mountedRef.current || seq !== reqRef.current) return;
      const assignment = assign?.services.find((s) => s.id === 'embedding');
      setLoaded({ status, assignment });
      setLoadError(null);
    } catch (err) {
      if (!mountedRef.current || seq !== reqRef.current) return;
      setLoaded((prev) => {
        if (prev) setRefreshError(err);
        else setLoadError(err);
        return prev;
      });
    } finally {
      if (mountedRef.current && seq === reqRef.current) {
        setLoading(false);
        setRefreshing(false);
      }
    }
  }, []);

  useEffect(() => {
    void load(true);
  }, [load]);

  if (loading && !loaded) {
    return (
      <Section title={t('settings.embed.title')} hint={t('settings.embed.hint')}>
        <p role="status" className="text-xs text-fg-muted">{t('common.loading')}</p>
      </Section>
    );
  }

  if (loadError && !loaded) {
    return (
      <Section title={t('settings.embed.title')} hint={t('settings.embed.hint')}>
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{t(embeddingErrorKey(loadError))}</p>
          <Button type="button" size="sm" variant="secondary" className="min-h-touch" onClick={() => void load(true)}>
            {t('common.tryAgain')}
          </Button>
        </div>
      </Section>
    );
  }

  if (!loaded) return null;

  const { status, assignment } = loaded;
  const activeModel = status.projects.active?.model ?? assignment?.model ?? null;
  const isOff = Boolean(status.service?.managed && !status.service.enabled) || assignment?.state === 'off';
  const damaged = status.projects.damaged;
  const badge = stateBadge(status, assignment);
  const sharesWithDiary = diarySharesEmbeddingAddress(status, assignment);

  return (
    <Section title={t('settings.embed.title')} hint={t('settings.embed.hint')}>
      <div data-admin-embedding="" className="flex min-w-0 flex-col gap-3 rounded-lg bg-surface p-3.5">
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 flex-col gap-0.5">
            <span className="text-xs text-fg-muted">{t('settings.embed.currentLabel')}</span>
            <span data-embedding-active="" className="break-words text-sm font-medium text-fg">
              {isOff
                ? t('settings.embed.offValue')
                : activeModel
                  ? modelDisplayName(activeModel)
                  : t('settings.embed.noneActive')}
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Badge variant={badge.variant} data-embedding-state="">{t(badge.key)}</Badge>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="min-h-touch"
              disabled={refreshing}
              data-embedding-refresh=""
              aria-label={t('settings.embed.refresh')}
              onClick={() => void load(false)}
            >
              <RefreshCw aria-hidden strokeWidth={1.75} className="size-4" />
              {t('settings.embed.refresh')}
            </Button>
          </div>
        </div>

        {damaged && (
          <p role="alert" className="rounded-md bg-danger/10 p-2.5 text-xs text-danger">
            {t('settings.embed.errDamaged')}
          </p>
        )}

        <p data-embedding-readonly-note="" className="break-words text-xs text-fg-muted">
          {sharesWithDiary ? t('settings.embed.sharedWithDiaryNote') : t('settings.embed.readOnlyNote')}
        </p>

        {refreshError != null && (
          <p role="alert" data-embedding-feedback="" className="break-words text-xs text-danger">
            {t(embeddingErrorKey(refreshError))}
          </p>
        )}
      </div>
    </Section>
  );
}
