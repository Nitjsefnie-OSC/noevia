// One rule for every way to start a tune on this machine (the Engine page, the queue after a download, the tray, a resume): a tune writes its own settings over
// what stands in the engine's file, with no way back from the page. So nothing starts unless the server itself says that it leaves models set up by hand alone,
// and never for a model that it skips.
import { useCallback, useEffect, useState } from 'react';
import { useModelsChanged } from '../../shared/models-changed';
import { mayTune, type UntunedScan } from './autotune-parse';
import { fetchUntunedModels } from './engine-api';

/** For what is shown: false until the server has answered. Asks only while `ask` is true, and again when the models change. */
export function useMayTune(ask: boolean): { may: (models: readonly string[]) => boolean; answered: boolean } {
  const [state, setState] = useState<{ scan: UntunedScan | null; answered: boolean }>({ scan: null, answered: false });
  const [turn, setTurn] = useState(0);
  useModelsChanged(() => setTurn((n) => n + 1));
  useEffect(() => {
    if (!ask) return;
    let gone = false;
    fetchUntunedModels().catch(() => null).then((scan) => { if (!gone) setState({ scan, answered: true }); });
    return () => { gone = true; };
  }, [ask, turn]);
  const { scan } = state;
  return { may: useCallback((models: readonly string[]) => mayTune(scan, models), [scan]), answered: state.answered };
}
