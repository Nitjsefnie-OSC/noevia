'use strict';
// What the server does with `was` in POST /api/projects/<id>/config (rs/crates/server-projects config.rs), for the stub server and the client tests: nothing is
// written over unseen. The cases both answer alike are in rs/contracts/project-memory/together.v1.json.
const MOST = 50;

/** The memory to keep when `mine` and `now` both started from `was`; null when the person has to say. */
function together(was, mine, now) {
  const same = (a, b) => a.length === b.length && a.every((l, i) => l === b[i]);
  if (same(now, was) || same(now, mine)) return mine;
  const came = (list) => [...new Set(list.filter((l) => !was.includes(l)))];
  const both = was.some((l) => !mine.includes(l) && !now.includes(l));
  if (both && !same(came(mine).sort(), came(now).sort())) return null;
  const all = mine.filter((l) => !was.includes(l) || now.includes(l));
  for (const line of came(now)) if (!all.includes(line)) all.push(line);
  return all.length <= MOST ? all : null;
}

/** Applies a patch to `project`. Returns the status and the body to answer. */
function configure(project, { was, ...patch }) {
  const no = (changed, now) => [409, { error: 'Project changed; retry.', changed, now }];
  if (was && 'instructions' in was) {
    const now = project.instructions || '';
    if (was.instructions !== now && patch.instructions !== now) return no('instructions', now);
  }
  if (was && 'memories' in was) {
    const all = together(was.memories, patch.memories, project.memories || []);
    if (!all) return no('memories', project.memories || []);
    patch.memories = all;
  }
  Object.assign(project, patch);
  return [200, { ok: true, ...(was && 'memories' in was ? { memories: patch.memories } : {}) }];
}

module.exports = { together, configure };
