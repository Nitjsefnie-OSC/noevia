# Noevia UI v2: Phase 1 shell

The five-surface shell from the UI council (OPUS-DESIGN-SPEC, NEON-ARCHITECTURE-PLAN Phase 1):
Chat, Agents, Projects, Diary and Engine. It has no sample data: every screen reads the server.

- `npm run dev` serves it at http://localhost:5174/ (and /ui-v2.html) (there is a hash route per surface: `#/agents`, `#/engine`…).
- `npm run build` writes `dist/` (`ui-v2.html`, the same page as `index.html`, `v2-assets/`), and `npm run preview` serves that build.
- `npm run lint:v2` enforces the spec's ⚙ rules: one token file, no literals, arbitrary values,
  z-index, hand-rolled overlays, blur/glass, `transition: all` or `100vh`.

**Build:** `vite.v2.config.ts` is the only Vite config (the classic client was removed). Tailwind reaches only `src/v2` (`tokens.css` imports it with
`source("./")`).

**Layout:** `tokens.css` holds every value. `components/ui/` holds the shadcn-style primitives (Radix and
Vaul). `shell/` holds the rail, the topbar and inspector layout, the mobile tab bar and the settings
dialog. `surfaces/` holds one file per surface.

## Unfinished features (2026-11-29)

Nothing that looks real but does nothing is shown to a normal user. **Show unfinished features** (administrators only)
is stored as `noevia.v2.showUnfinished`, **off by default**; Settings > Layout has its switch while it is on. The server's own switches are on the page
each belongs to (`lib/feature-places.ts`, drawn by `shell/FeatureRows.tsx`); a new one in `contracts/features/catalog.json` needs a place there and a sentence `settings.switch.<id>`. One hook, `useShowUnfinished()`
(`lib/unfinished.tsx`), reads it; the rules for which surfaces and quick actions exist live in
`lib/unfinished-model.ts` (pure, unit-tested). With it off: Agents shows only the live code tasks, the tools list and,
when `/api/agents/*` answers, the feed and runs; the sample composer, run, access rules, connectors, routines, outputs,
remote browser, Vault, the Diary preview and the Chat | Agent segment are hidden. With it on, today's labelled `Sample` and
`Preview` screens come back. Audit and plan: `docs/qa/v2-placeholder-audit-2026-11-29.md`, `docs/qa/v2-ia-proposal-2026-11-29.md`.
Tests: `tests/client/v2-unfinished.test.cjs`.

## Getting in (2026-11-29)

The v2 sign-in screen handles passkey sign-in (primary when the browser supports WebAuthn and the address is a host name,
password behind "Use a password instead"), invitation links (`?invite=<token>`) and recovery links (`?recovery=<token>`).
The token is read once, taken off the address bar and kept only in memory (`data/session.tsx`). Rules and plain-words error
mapping: `lib/get-in-model.ts`; passkey ceremonies: `data/passkeys.ts`; forms: `shell/GetIn.tsx`. Settings > Security adds a named
passkey in place. First-run setup of a brand-new server is the v2 setup wizard (`shell/SetupWizard.tsx`). Tests: `tests/client/v2-get-in.test.cjs`.

## Projects (2026-11-29)

A project can be used fully without the classic screen: edit its instructions (`ProjectCards.tsx` `InstructionsCard`), see and fix its memory
(`MemoryCard`), archive and restore it (Yours and Archived tabs, `ArchiveDialog`), add, see and delete its files (`ProjectFiles.tsx` `FilesCard`:
button, drag and drop, a dropped or chosen folder) and, inside a project, add files from the composer's Add menu. Uploads use classic's own
functions and limits (`uploadProjectFile`, `uploadUnderFreeName`, `sources.ts` `uploadLimit`, `folder-import.ts`); progress and refusals are in plain words
(`lib/projects-model.ts`, pure and tested; `data/project-uploads.ts` keeps the progress rows). Every delete or forget asks first. Not done: linked
storage folders and Refresh from storage, rename and icon, pin and sort. Tests: `tests/client/v2-projects.test.cjs`; `qa/v2-stub-server.cjs` answers the upload, file delete and folder plan routes.

## Chat attachments (2026-11-29)

A chat message can carry files and pictures: the Attach button in the composer, files dropped anywhere on the chat pane, and a picture pasted from the
clipboard. Each file is uploaded the way classic does it (`uploadProjectFile`, `uploadUnderFreeName`, 25 MB a file and 60 MB for a PDF) into the open
project, or for a free chat into the chat's own storage (`POST /api/chats/:id/context`, made on first use). The files wait as chips (with remove) and go
with the next message: the names are shown on the sent message and the picture ids are sent as `turnImageIds` (at most 12, newest kept), which is what
makes the model look at them. Retry, Regenerate and Edit send them again. Pure rules: `lib/chat-attach.ts`; state: `data/chat-attachments.ts`;
chips: `components/AttachmentChips.tsx`. The project page's composer (starting a chat) still adds files to the project only. Tests:
`tests/client/v2-chat-attach.test.cjs`; `qa/v2-stub-server.cjs` answers the chat-context route and gives pictures an asset id.

## Diary (2026-11-29)

The Diary can be written in v2. `surfaces/DiaryEditor.tsx` opens a day (today by default, any past day by the Edit button or the date box), shows the text under its date heading, and saves it to `Entries/<day>.md` through the Diary's own file routes (`readFile` and `writeFile` in `diary-workspace.ts`, the path classic's editor uses): the save carries the version it read, so a day changed elsewhere answers 409 and nothing is replaced until the person picks the saved version or keeps theirs (both confirm). Storage down, a rejected storage sign-in and throttling are worded in plain language (`lib/diary-model.ts` `saveFailure`, the same causes as `diary-errors.ts`). Unsaved text is kept in this tab (sessionStorage, per account and day) and comes back after a reload; it is removed when saved or discarded, and a draft started against an older version is never saved over a newer one. A day the Diary keeps outside its day file is shown but not editable, so no second copy is made. The reader shows each day heading once (`dayBody`). Not done: the diary assistant conversation and "Reflect" (classic saves through the model stream), the storage status banner, the Markdown file workspace, notes-app sharing, and writing into a local folder. No entry text is ever logged. Tests: `tests/client/v2-diary.test.cjs`; `qa/v2-stub-server.cjs` answers the Diary source, month, file read and file write routes (`POST /api/qa-diary` sets a one-shot failure or an outside edit).

## Waiting approvals (2026-11-29)

A question the assistant asked ("may I change this file?") is shown again after a reload, or when it is waiting in another tab or on another device. `data/open-approvals.ts` (`useOpenApprovals`, called from `data/use-chat.ts`) asks `GET /api/tool-approvals?chat=<id>` through classic's `open-approvals.ts` while the open chat is not streaming here, and `surfaces/Chat.tsx` (`WaitingApproval`) shows the kept question with Approve / Allow for this chat / Deny (`POST /api/tool-approvals/:id`), or classic's "waiting in another tab or window" sentence when the server did not keep the content. A failed read says nothing. Tests: `tests/client/v2-approvals.test.cjs` (helper `tests/client/v2-dom-harness.cjs`); `qa/v2-stub-server.cjs` has two accounts (`qa-v2` administrator, `qa-member` member, both password `qa-v2-password`) and one waiting question in the chat "QA V2 grocery plan".

## Members and Features (2026-11-29)

Two Settings pages for administrators, in `shell/AdminPanes.tsx`: **Members** (list, invitation link, recovery link, switch off or on, remove) and **Features** (the server's feature switches and experiments). Both are listed by `SettingsPage.tsx` only for an administrator (`ADMIN_ONLY`), and each pane renders nothing and sends no `/api/admin/*` request for anyone else. They use classic's own calls (`src/api.ts`, `components/features/api.ts`). A made link is shown once, with a Copy button, and is gone when the page closes; Switch off and Remove ask first, and Remove needs the username typed. The older "Show unfinished features" switch is now labelled as this browser only. Tests: `tests/client/v2-admin.test.cjs`; the stub server has `qa-v2` (administrator) and `qa-member` (member).

Three Settings pages for every signed-in member (none calls `/api/admin/*`): **Response style** (page id and address stay `Assistant` and `#/settings/assistant`; renamed on screen in #187 so it does not read like the Assistants surface; `shell/AssistantPane.tsx`: answer style, reply language and custom instructions, `GET` and `PUT /api/account/instructions`; shows what is saved, keeps edits as a draft, and cannot save while the read has failed), **Memory** (`shell/MemoryPane.tsx`: list, edit, forget, clear, `GET` and `PUT /api/account/memory`) and **Your data** (`shell/DataPane.tsx`: export, import, retention with a confirmation that states how many chats go, and archived chats with Restore). Their requests are in `data/account-data.ts` (classic's own bodies). Tests: `tests/client/v2-assistant.test.cjs`, `v2-memory.test.cjs`, `v2-data.test.cjs`; the stub server answers all of these routes for both accounts (`QA_FAIL_ACCOUNT=1` makes the saves fail).

## Languages (2026-11-29, phases A, B and C)

The v2 screens speak the ten interface languages of classic (en-GB, en-US, de-DE, es-ES, fr-FR, it-IT, nb-NO, nl-NL, pt-BR, sv-SE). The language is the account `locale`
preference (the same record classic saves), then the browser's languages, then en-GB. It applies at once when it is changed in Settings > Account. Dates and
numbers follow it (`i18n/format.ts`: `formatDay`, `formatDateTime`, `formatPct`, `formatFixed`, ...; never `toLocaleString()` or the browser's own locale).

How it is built (`src/v2/i18n/`):

- **Areas.** Strings live in folders: `auth` (sign-in, in the first-paint chunk), `common` (Cancel, Save, ...), `shell`, `chat`, `settings` (the dialog, Appearance, Layout, Account, Privacy, Engine), `account` (the other Settings pages: Devices, Assistant, Memory, Your data, Members, Features, Backups, Web address and the Integrations sections), `setup` (the first-run wizard, its steps and the /device page), `projects` (the project list and page, its cards, Files, Skills, the Code, Research and Browser tabs, the task and pipeline cards), `uploads` (the few words the chat shares with the project Files card), `diary` (all Diary tabs, the editors, Trash, Transfer, Sharing, Storage and the save-failure words), `agents` (the Agents hub; registered by the Agents surface, not by `agents-api` and `agents-parse`, which the always-loaded availability probe reaches), `engine` (Engine, its administrator controls and the live strip) and `spaces` (Spaces and Assistants). Each has `en-GB.ts` (the source and the
  fallback), one file per other language (`de-DE.ts` ...), `en-US.ts` (only the words spelled differently) and a generated `index.ts` that registers them. English is imported by
  the screens that use it; every other language is its own build chunk, requested when the area's code has loaded. A key a language lacks shows the English, never the key.
- **Use.** `const t = useT();` in a component (it re-renders on a language change), `t('chat.memory.title')`, `t('rail.waiting', { count })`, `t.plural('chat.thoughtFor', n)`
  (keys `x.one` and `x.other`). Outside React (a model function, an event handler) `import { t } from '../i18n'`; it reads the language when called, so never keep a translated
  string in a module constant (use a function or a getter). A file imports the areas it uses for their side effect: `import '../i18n/chat';`. Keys are typed (`keys.ts`), so a
  mistyped key does not compile. Names that code keeps as English ids (Settings pages, surfaces) are shown through `i18n/labels.ts`.
- **First paint.** The sign-in screen needs only the `auth` area (a few kB). The signed-in app (`SignedIn.tsx`) waits for the account's saved language and its words before it
  shows, so there is no flash of English; a language changed later keeps the app on screen.
- **Adding strings.** Write the English into your component as `t('area.key')`, then put the nine translations in a bundle and run
  `node scripts/v2-i18n-add.cjs <area> <bundle.cjs>` (a bundle is `{ 'area.key': [en-GB, de-DE, es-ES, fr-FR, it-IT, nb-NO, nl-NL, pt-BR, sv-SE] }`; it writes all ten files, checks the
  placeholders, derives en-US spelling and regenerates `index.ts`; a new area also gets its line in `keys.ts`). `node scripts/v2-i18n-reuse.cjs <english.json> <out.cjs>` first copies what
  classic already says for the same English, so the same thing keeps the same word (Settings, Diary, Project). Tone follows classic: du, tú, vous, tu, du, je, você, du.
  `node scripts/v2-i18n-todo.cjs` lists the English still written straight into the screens, per file (it must show only the admin-only sample screens). A key may use letters, digits and `_` after the area (`projects.action.edit_file`). Keep a catalogue with the surface that uses it: a file that is always loaded (the chat, the shell) imports only the small areas it needs (`chat`, `shell`, `uploads`), and a heavy component such as the task card or the project upload strip is `lazyNamed` so its area loads on demand (`npm run build:v2` and look which chunk holds `projects.lib.yours`). A model or rule file never keeps a translated string in a module constant: it returns it from a function that calls `t()` when it is called.
- **Tests.** `tests/client/v2-i18n.test.cjs`: every key in all ten languages with the same placeholders and plural forms, fallback, formatters, German and Norwegian screens (the Settings pages, Devices, the setup wizard, the project list, a project page and its three tabs), the live
  switch, and the converted-files rules: a file listed in `CONVERTED` may not gain an English sentence, must import every area whose keys it writes, and every file that uses the layer must be listed. Still English on purpose, listed with their text in the test: the "Show unfinished features" administrator switches (Settings > Advanced, the Agents workspace-mode switch). Nothing with sample data is behind that switch any more. **The whole-tree rule:** no file under `src/v2` may hold an English sentence outside that allow-list, so a new screen is translated when it is written. A date or number goes through `i18n/format.ts` (`formatDay`, `formatLongDay`, `formatClock`, `formatList`, `formatSize`...), never `toLocaleString()`. The shared classic catalogue is still loaded for the shared helpers v2 calls (see docs/qa/v2-classic-removal-plan-2026-11-29.md, row I10).
