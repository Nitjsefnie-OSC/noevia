// The start pages' own code, named in the page: `<link rel="code-of-page" data-page="novie" href="…">`, which no browser fetches. src/v2/data/first-load.ts turns the
// ones of the page he opens into real preloads, so they come with the app's code and not a trip after it. A list, not an import(): an import from the entry
// would make the bundler cut the code that the app and its pages share into many small files.
import type { HtmlTagDescriptor, Plugin } from 'vite';

export const PAGE_CODE = { novie: 'src/v2/surfaces/NovieChat.tsx', code: 'src/v2/surfaces/Code.tsx' } as const;
const APP = 'src/v2/shell/SignedIn.tsx';

interface Chunk { type: string; fileName: string; imports?: string[]; moduleIds?: string[]; viteMetadata?: { importedCss?: Iterable<string> } }

/** Every file a page adds to what the app has brought already. */
export function pageCodeTags(bundle: Record<string, Chunk>): HtmlTagDescriptor[] {
  // By what is in it: a file whose code others share too has no entry of its own named (Rollup's facadeModuleId is null then).
  const chunkOf = (file: string) => {
    const found = Object.values(bundle).find((c) => c.type === 'chunk' && c.moduleIds?.some((id) => id.replace(/\\/g, '/').endsWith('/' + file)));
    if (!found) throw new Error(`page-code: ${file} is in no file of the build`);
    return found.fileName;
  };
  const files = (start: string): Set<string> => {
    const seen = new Set<string>(); const css = new Set<string>(); const next = [start];
    for (let name = next.pop(); name; name = next.pop()) {
      const chunk = bundle[name];
      if (seen.has(name) || chunk?.type !== 'chunk') continue;
      seen.add(name); next.push(...(chunk.imports ?? []));
      for (const sheet of chunk.viteMetadata?.importedCss ?? []) css.add(sheet);
    }
    return new Set([...seen, ...css]);
  };
  const app = files(chunkOf(APP));
  return Object.entries(PAGE_CODE).flatMap(([page, file]) => [...files(chunkOf(file))].filter((name) => !app.has(name)).map((name) => (
    { tag: 'link', attrs: { rel: 'code-of-page', 'data-page': page, href: `/${name}` }, injectTo: 'head' as const })));
}

export function pageCode(): Plugin {
  return { name: 'noevia-page-code', apply: 'build', transformIndexHtml: { order: 'post', handler: (_html, ctx) => (ctx.bundle ? pageCodeTags(ctx.bundle as unknown as Record<string, Chunk>) : []) } };
}
