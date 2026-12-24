import { useFeatureFlagState } from '../../shared/features/useFeatureFlags';
import type { FeatureName } from '../../shared/features/api';

/** A server feature switch (GET /api/features, shared with classic and cached once for every reader). `on` is true only once the server
 *  has answered and says yes: until then, and when the read fails, the feature is off and sends no request of its own. `failed`: it is off because the read got no answer. */
export function useFeature(name: FeatureName): { on: boolean; known: boolean; failed: boolean } {
  const { flags, settled, failed } = useFeatureFlagState();
  return { on: settled && flags[name] === true, known: settled, failed };
}
