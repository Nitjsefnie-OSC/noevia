import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { resolve } from 'node:path';
import pkg from './package.json' with { type: 'json' };
import { pageCode } from './scripts/page-code';

// The web client (src/v2). The classic client and its vite.config.ts were removed; this is the only config.
//   npm run dev     -> http://localhost:5174/  (and /ui-v2.html)
//   npm run build   -> dist/ (scripts/build.cjs: this config, then dist/index.html = dist/ui-v2.html, then the stamp)
//   npm run preview -> serves dist/
// The page is built from ui-v2.html (assets in /v2-assets/). scripts/build.cjs also writes the same page as
// index.html so a server that falls back to dist/index.html serves it at "/" with no change.
function rootIsV2Page(): Plugin {
  // Dev and preview only: "/" and "/index.html" answer with ui-v2.html (the build emits that copy itself).
  const rewrite = (req: { url?: string }, _res: unknown, next: () => void) => {
    if (req.url && /^\/(index\.html)?(\?|$)/.test(req.url)) req.url = '/ui-v2.html' + (req.url.includes('?') ? req.url.slice(req.url.indexOf('?')) : '');
    next();
  };
  return { name: 'noevia-root-is-v2', configureServer(server) { server.middlewares.use(rewrite); }, configurePreviewServer(server) { server.middlewares.use(rewrite); } };
}

export default defineConfig({
  plugins: [react(), tailwindcss(), rootIsV2Page(), pageCode()],
  // Baked into the bundle so the running page can tell whether it is the build the server would serve now (src/shared/stale-shell-guard.ts, #311).
  // Same value as scripts/stamp-icons.cjs (which writes version.json): STAMP_VERSION, else the package version.
  define: { __NOEVIA_BUILD__: JSON.stringify(process.env.STAMP_VERSION || pkg.version) },
  server: {
    port: 5174,
    proxy: {
      '/api': { target: process.env.UI_PROXY_TARGET || 'http://localhost:8021', changeOrigin: true },
    },
  },
  preview: { port: 5174 },
  // public/ (manifest, icons, apple-touch icon, layout-mode.js, v2-boot.js) is copied beside the page so the installed app, the icons and the
  // before-paint scripts are served for it too.
  publicDir: resolve(import.meta.dirname, 'public'),
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    // /v2-assets/ (not /assets/): the server serves it immutable, and an old page's /assets/* URLs never collide with it.
    assetsDir: 'v2-assets',
    rollupOptions: { input: { v2: resolve(import.meta.dirname, 'ui-v2.html') } },
  },
});
