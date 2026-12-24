'use strict';
// noevia#4557: a search hit counts only while its file is in the project's list. The index follows the list a moment later (its queue), and an entry
// whose removal was lost would otherwise answer for a file that is gone. Chats check this already (rag.cjs filesContext); the search tool and
// research ask here. The Rust front does the same in research_routes.rs `listed_hits`.
function listedHits(project, hits) {
  const names = new Set((Array.isArray(project?.files) ? project.files : []).map((f) => f?.name).filter((n) => typeof n === 'string'));
  return (Array.isArray(hits) ? hits : []).filter((h) => names.has(h?.file));
}
module.exports = { listedHits };
