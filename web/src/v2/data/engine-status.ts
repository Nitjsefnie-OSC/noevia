import { useEffect, useState } from 'react';
import { fetchStats } from '../../shared/api';
import type { LiveStats } from '../../shared/types';

export interface EngineStatsState {
  /** The latest reading, or null until the first answer and after a failed poll. */
  stats: LiveStats | null;
  /** True when the latest poll failed, so the reading is unknown rather than still loading. */
  failed: boolean;
}

/** The real engine state from GET /api/stats, with whether the latest poll failed. */
export function useEngineStatsState(pollMs = 30_000, enabled = true): EngineStatsState {
  const [state, setState] = useState<EngineStatsState>({ stats: null, failed: false });
  useEffect(() => {
    if (!enabled) return;
    let live = true;
    const read = () => {
      if (document.visibilityState !== 'visible') return;
      fetchStats()
        .then((s) => { if (live) setState({ stats: s, failed: false }); })
        .catch(() => { if (live) setState({ stats: null, failed: true }); });
    };
    read();
    const timer = window.setInterval(read, pollMs);
    return () => { live = false; window.clearInterval(timer); };
  }, [pollMs, enabled]);
  return state;
}

/** The real engine state from GET /api/stats (null until the first answer, or when it cannot be read). */
export function useEngineStats(pollMs = 30_000): LiveStats | null {
  return useEngineStatsState(pollMs).stats;
}
