import { apiFetch } from '../api';
import { cached, invalidateCached } from '../request-cache';

export type FeatureName = 'stepSupervision' | 'systemOneRouting' | 'toolGate' | 'previews' | 'diaryMcpWrite' | 'deepResearch' | 'offsiteBackup' | 'toolRouter' | 'codeHarness' | 'plannerReview' | 'browserExecutor' | 'kiwix' | 'chatgptOAuth' | 'nativeClientAuth' | 'chatFraming' | 'routingModes' | 'engineView' | 'enginePlacementApply' | 'perChatModel' | 'specialistRuns' | 'agents' | 'aiProviders' | 'aiPane' | 'modelCatalog' | 'cliSignIn' | 'generativeUi' | 'steerQueue' | 'memorySettings' | 'workspaceHermes' | 'workspaceN8n' | 'workspaceNovieHand' | 'novieTab' | 'novieHears' | 'signInHistory' | 'mail' | 'diaryTalk';
export type FeatureFlags = Partial<Record<FeatureName, boolean>>;
/** `id` is the flag name and the stable key the label and description are translated by
 *  (features.item.<id>.*, #618); `label`, `description` and `unavailable` are the server's English,
 *  the fallback for an id this build has no translation for. `unavailableId` names a reason the
 *  server can identify (features.unavailable.<id>). */
export interface FeatureInfo { id?: string; name: FeatureName; label: string; description: string; enabled: boolean; source: 'default' | 'env' | 'admin'; locked: boolean; env: string; pendingRestart?: boolean; experimental?: boolean; unavailable?: string | null; unavailableId?: string | null }

export const FEATURES_CHANGED = 'noevia:features-changed';

// #422: `useFeatureFlags()` is consumed directly (App) and through two further wrapper hooks
// (useResearchAccess, useCodeAccess) that each mount their own instance, so one project view can
// ask for the flags three times on the same load. `FEATURES_KEY` is the shared cache slot (see
// request-cache.ts); the listener below invalidates it the moment an admin save fires the
// existing `FEATURES_CHANGED` event, so every mounted `useFeatureFlags()` still gets the fresh
// answer it already re-fetches on that event, instead of the one still sitting in cache. A 401
// (`noevia:unauthorized`) means this browser's flags may no longer be this session's to read.
const FEATURES_KEY = 'noevia:features';
if (typeof window !== 'undefined') {
  window.addEventListener(FEATURES_CHANGED, () => invalidateCached(FEATURES_KEY));
  window.addEventListener('noevia:unauthorized', () => invalidateCached(FEATURES_KEY));
}

async function read<T>(response: Response, fallback: string): Promise<T> {
  if (!response.ok) {
    let message = fallback;
    let id: string | undefined;
    let code: string | undefined;
    try { const body = await response.json(); message = body.error || fallback; if (typeof body.errorId === 'string') id = body.errorId; if (typeof body.code === 'string') code = body.code; } catch { /* keep fallback */ }
    // `id` is the server's stable name for the message (#624), so the page can word it in the interface language.
    throw Object.assign(new Error(message), { id, code, status: response.status });
  }
  return response.json() as Promise<T>;
}

export const fetchFeatureFlags = () => cached(FEATURES_KEY, () => apiFetch('/api/features').then(r => read<{ flags?: FeatureFlags }>(r, 'Could not load features')).then(b => (b && b.flags && typeof b.flags === 'object' ? b.flags : {})));
export const fetchFeatureSettings = () => apiFetch('/api/admin/features').then(r => read<{ features: FeatureInfo[] }>(r, 'Could not load features')).then(b => b.features);
export const saveFeature = (name: FeatureName, enabled: boolean) => apiFetch(`/api/admin/features/${encodeURIComponent(name)}`, {
  method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ enabled }),
}).then(r => read<FeatureInfo>(r, 'Could not save the feature')).then(v => { invalidateCached(FEATURES_KEY); return v; });
