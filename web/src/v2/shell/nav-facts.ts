import { useAgentsAvailable } from '../data/agents-availability';
import { useAiAvailable, useLibraryAvailable } from '../data/ai-availability';
import { useAreas } from '../data/areas';
import { useCodeAccess } from '../data/code-tasks';
import { useSession } from '../data/session';
import { useShowUnfinished } from '../lib/unfinished';
import type { NavFacts } from '../lib/unfinished-model';

/** What the rail, the mobile tabs and the route fallback need to decide which surfaces to offer. */
export function useNavFacts(): NavFacts {
  const unfinished = useShowUnfinished();
  const agentsAvailable = useAgentsAvailable();
  const aiAvailable = useAiAvailable();
  const libraryAvailable = useLibraryAvailable();
  const areas = useAreas();
  const codeAvailable = useCodeAccess() === 'allowed';
  const { user } = useSession();
  return { unfinished, agentsAvailable, aiAvailable, libraryAvailable, isAdmin: user.role === 'admin', codeAvailable, diaryEnabled: user.diaryEnabled !== false, spacesAvailable: areas.spaces, assistantsAvailable: areas.assistants };
}
