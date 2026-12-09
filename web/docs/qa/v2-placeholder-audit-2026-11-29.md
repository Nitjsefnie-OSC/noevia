# v2 placeholder audit, 2026-11-29

Branch `v2-novice` (from 7fd8a80). Read-only audit of `src/v2/**`: no code changed. Method: read every file in `src/v2/shell`, `surfaces`, `components`, `genui`, `data`, grep for `mock|sample|Sample|Preview|preview|disabled|coming|soon|TODO|SAMPLE`, and check each hit against the routes in `src/api.ts` and the classic UI (`src/components/*`). No screenshots were taken (no Playwright in this checkout; findings come from the code, which is deterministic for these screens).

## How to read this

Classes:
- **A** can be wired now to a route that already exists (the classic UI proves it works).
- **B1** the route exists but sits behind the Agents backend switch (`NOEVIA_AGENTS_FEED`, noevia#3423/#3424): small front-end work, and the screen is only real once the switch is on.
- **B2** needs a backend that does not exist yet (route and data named in the row).
- **C** hide (or reword) because it looks real and does nothing, or it claims a result that did not happen.

"Hide now" = until it is real, a new user should not see it. Every B2 and C row is hide-now; B1 rows are hide-now while `/api/agents/*` answers 404 (today's production default, switch OFF).

Today's production state matters: the Agents backend switch is OFF, so Agents shows its full sample data. Rows marked "even when ON" stay fake after the switch is turned on.

Honesty note: a screen can be partly honest (a `Sample` badge or the `PreviewNote` banner). Those rows are still listed, because the owner reached them and read them as real. The banner is also removed when the Agents backend is on (`Agents.tsx:1715`), while several panels below stay sample.

## Inventory (49 elements)

### Shell and Settings

| # | screen > element | file:line | what it shows | what a user assumes | class |
|---|---|---|---|---|---|
| S1 | Top bar (every page) > "Remote Browser" pill | `QuickToggles.tsx:46,51` | A green/hollow dot you can flip; remembered per device only. Tooltip says "Preview: agents do not use it yet". | Agents and chat will browse the web for me | B2 (a remote browser container; no route) |
| S2 | Rail > Quick action "Scheduled" | `Rail.tsx:75` | Opens Agents > Tasks: 7 sample tasks (switch off) or brief runs (on) | A list of my scheduled jobs | B2 (no schedule route; S1 answers `routines_unavailable`) |
| S3 | Rail > Quick action "Daily brief" | `Rail.tsx:76` | Opens Agents > Feed: 7 invented cards (switch off) | Today's brief about my life | B1 (`GET /api/agents/feed`, `POST /api/agents/runs {kind:'brief'}`) |
| S4 | Rail > Projects rows (up to 8) | `Rail.tsx:143` | Every row runs `nav('projects')`, which opens the library, not that project | Opens that project | A (`go('projects', p.id)`; the library already does this at `Projects.tsx:377`) |
| S5 | Rail and mobile tab bar > "Diary" | `Rail.tsx:35`, `AppShell.tsx:24` | Always listed, even for an account with Diary switched off | Diary is available to me | A (hide when `AuthUser.diaryEnabled` is false, `api.ts:90`; the switch is Settings > Account) |
| S6 | Settings > Appearance > "Reduce motion" | `SettingsDialog.tsx:226` | A switch with no state and no handler; flips and changes nothing | Turns animation off | A (store a pref, set a `data-` attribute that the CSS already respects; or delete it, `motion-safe` already follows the system) |
| S7 | Settings and sign-in > hand-offs to the classic page (7 links) | `SettingsPanes.tsx:156,189,195,203,251`; `Rail.tsx:376`; `SignIn.tsx:39` | Passkeys, storage, providers, ChatGPT connect, export/delete data, setup, invitations all open the old UI | v2 is a complete app | A (routes exist: `passkeyRegistrationOptions`, `saveStorage`, `createProvider`, `startChatGptLogin`, `/api/admin/*` in `api.ts`); low priority, not fake but a dead end |
| S8 | Engine > Auto-tune, Agents > Remote browser > copy | `Engine.tsx:197`; `Agents.tsx:220` | "Phase 2 wires this to the auto-tune script", "appears here in Phase 3" | (internal planning words shown to users) | C (reword or remove with the element) |

### Chat

| # | screen > element | file:line | what it shows | assumes | class |
|---|---|---|---|---|---|
| CH1 | Chat home > 3 suggestion rows | `mock.ts:42`; `Chat.tsx:294-309` | "Summarise what changed in my HomeLab this week", "Plan meals around what I have", "Fix home Wi-Fi dropouts on the upstairs mesh". Each really sends the text to the model. | Suggestions built for me from my data | C (replace with generic starters, or build from the user's own recent chat titles in `useWorkspace()`) |
| CH2 | Chat home / top bar > "Chat \| Agent" segment | `Chat.tsx:38-45,278,292` | "Chat" is permanently selected; "Agent" is a link to Agents > Feed, not a mode | Switches how my next message is handled | C (remove; Agents is already one click away) |
| CH3 | Composer > "+" > Add files | `Composer.tsx:76` | Disabled, tooltip "Attach files in the classic chat for now" | Attach a file | A (`streamChat` already sends `files` in `POST /api/chat`, `api.ts:837`) |
| CH4 | Composer > "+" > Project context | `Composer.tsx:77` | Disabled, "Not available in v2 yet" | Choose what context the chat sees | C (a chat inside a project already uses that project; duplicate of Projects) |
| CH5 | Composer > "+" > From the vault | `Composer.tsx:78` | Disabled | Pull in a note | B2 (no vault route in `src/api.ts`; "Brain to Logseq" is planned) |
| CH6 | Composer > "+" > Tools and "Connectors (MCP)…" | `Composer.tsx:79,81` | Both items go to Agents > Access, a page that is half sample (rows AG18 to AG21) | Manage what this chat can use | A (real list already exists: `GET /api/toolboxes/permitted` via `fetchPermittedTools`, and `GET /api/connectors` in classic); point the item at the real part only |
| CH7 | Chat > interactive cards (choices, forms) with a "Preview" badge | `Renderer.tsx:259-280`; `Chat.tsx:132-133` | Clicking locks the card to a "done" state; the event is only pushed to `window.__uiEvents` for QA | The assistant received my answer | B2 (S5: `POST /api/chat/ui-events`); show read-only until then |

### Agents (today: switch OFF, so all of this is sample)

| # | screen > element | file:line | what it shows | assumes | class |
|---|---|---|---|---|---|
| AG1 | Feed > 7 cards | `mock.ts:231-273`; `Agents.tsx:686` | Invented events ("Invoice #1042 is due Friday", "Restart the docling sidecar", chemistry problem set). Each has a `Sample` badge. 3 of them are approvals with disabled Approve/Deny. | What my always-on agent did | B1 (`GET /api/agents/feed`, kinds `briefing` and `update` only); the `alert` and `approval` kinds are B2 (S4) |
| AG2 | Feed > "While you were away" | `mock.ts:276`; `Agents.tsx:1413-1458` | Fake counts 3 / 4 / 4 and three invented sentences | A real recap | B1 (`GET /api/agents/summary?since=` gives `away.{finished,outputs,needs,lines}`; already used when ON) |
| AG3 | Feed > channel pills and "+ New channel" | `mock.ts:214`; `Agents.tsx:534-578,1689-1705` | `#server-management`, `#school`, `#small-business` are the owner's life. "New channel" stores a name in React state, lost on reload, files nothing. | I can create a place where the agent files things | B1 for channels derived from feed and runs (done when ON); "New channel" is C (no route) |
| AG4 | Feed > Approve / Deny on approval cards | `Agents.tsx:482-483,495-496` | Sample: disabled. ON: enabled, but `POST /api/agents/approvals/{id}` returns 404 in S1 ("Approvals are not available yet") and none are emitted | I decide an agent's request | B2 (S4) |
| AG5 | Feed > "Open in Remote Browser" button | `Agents.tsx:484,497` | Opens the fake desktop (AG14) | Take over the agent's browser | B2 |
| AG6 | Feed > composer "Ask the always-on agent, or describe a new task…" | `Agents.tsx:765-792,1565` | Send never reaches a server: it opens the harness picker (AG9) and then a canned run (AG10). `POST /api/agents/runs` only accepts `kind:'brief'`. Fake even when ON. | I gave the agent a task | C (hide) |
| AG7 | Feed > composer > "Project" select | `mock.ts:109`; `Agents.tsx:680,772` | HomeLab / Noevia / Kitchen, even when ON | My projects | A (`useWorkspace().projects`, `workspace.tsx`) if the composer is ever kept |
| AG8 | Feed > composer > approval chip ("Ask first / Approve for me / No approvals") | `Agents.tsx:59-101,679,781` | Stores a choice in React state that nothing reads; offers "Skip all approvals" | Sets how my agent asks permission | C (hide; real later with S4, S1 only has `settings.fullAuto`) |
| AG9 | Feed and Stream > "Run this with…" harness chooser | `Agents.tsx:104-163`; `mock.ts:13,87,95` | 6 harness names (Hermes, OpenCode, Qwen tool harness, DeepSeek reasoner…), subscriptions marked connected/disconnected, a "remember for this project" switch with no state | Pick the engine for the run | C. Its local-model select alone is A (`fetchInstalledModels`) |
| AG10 | Feed and Stream > the run that starts (plan, Start, "Researcher wants to write a file", "Run flow", "Open the gate") | `Agents.tsx:263-297,1376-1411`; `mock.ts:292` | Canned 3-step plan about the HomeLab vault; Start shows a write-approval card with three disabled buttons; "Open the gate" animates a fake success | An agent is running | C (hide) |
| AG11 | Tasks (switch off) > "Sample tasks": 7 rows, Mark resolved, Archive, "Add a task…" form | `mock.ts:327`; `Agents.tsx:938-967,1011,1060-1091` | Local React state only; the add form appends to a local list | A task tracker | B1 (`GET /api/agents/runs`, `POST …/cancel`, `…/archive`, all wired when ON). "Add a task" is B2 (only `kind:'brief'` is accepted) |
| AG12 | Tasks > "Scheduled routines" (3 routines with on/off switches) and 3 agents (Overseer, Researcher, Gardener) | `mock.ts:59,79`; `Agents.tsx:1092-1122` | Not gated on `live`: shown **even when ON**. Switches are uncontrolled (`defaultChecked`). | I can schedule and switch things | B2 (no schedule or agent-roster route) |
| AG13 | Tasks / Console > "Open run" and the inspector "Run tree" | `mock.ts:67`; `Agents.tsx:1326-1338,1029,1047` | Always the same sample tree ("Overseer: Summarise this week in HomeLab"), whichever run you clicked, **even when ON** | The detail of the run I clicked | B1 (`GET /api/agents/runs/{id}`; `fetchAgentRun` exists at `agents-api.ts:104`, no UI) |
| AG14 | Inspector > "Remote browser" tab | `Agents.tsx:198-252` | `Sample` badge, fake URL bar `searx.local/search?q=llama.cpp+--fit`, "Take control" switch, a Snapshot button that prints "Captured viewport snapshot" | A live browser I can take over | B2 + C (the Snapshot line claims a capture that did not happen) |
| AG15 | Operator Console mode > Sessions / Run / Workspace panes | `mock.ts:301,311`; `Agents.tsx:1591-1680` | Sessions are real when ON; the run tree, tool log, "Run flow" and 6 workspace files (with Download) are always sample, with no Sample badge | Detail of my session | B1 for run tree and log (run `steps`); workspace files B2 |
| AG16 | Minimal Stream mode > stream and dots | `Agents.tsx:1491-1575` | Sample FEED and TASKS when OFF | Live background work | B1 |
| AG17 | Outputs tab (5 outputs, type filter, preview, Copy, Download) | `mock.ts:341`; `Agents.tsx:1127-1172,1298-1324` | `Sample` note; Copy and Download act on the sample text | Files my agents produced | B2 (no outputs route in S1) |
| AG18 | Access > "Sample access rules": 8 switches (Project vaults, Nextcloud, Personal inbox, Calendar, MODELHOST, Apphost, 6 credentials, Chromium sandbox) | `mock.ts:352-376`; `Agents.tsx:1234-1257` | Uncontrolled switches, all "on". Text such as "never sends without you" and "Never in model context" | Real permissions with a safety guarantee | B2 (S3/S4) + C. Unbacked safety claims are the worst kind of placeholder |
| AG19 | Access > "Subscriptions and harnesses" (5 rows) | `mock.ts:87`; `Agents.tsx:1258-1273` | "Claude Code: connected", "OpenAI Codex: connected", "Gemini CLI: disconnected", "Local B50: busy"; disabled Connect | Which AI accounts are linked | B2. Only a ChatGPT row can be real (`GET /api/providers/chatgpt`) |
| AG20 | Access > "Suggested connectors (MCP)": GitHub, Logseq, Home Assistant, Unraid | `mock.ts:378`; `Agents.tsx:1274-1286` | The Connect button turns into a green "Connected" badge in React state | I connected it | B2 (S3/S4). The connectors classic really has are Google Drive and Nextcloud (`GET /api/connectors`, `POST /api/connectors/gdrive/connect`): A for those two |
| AG21 | Access > "Add an MCP server by URL" | `Agents.tsx:1289-1292` | Add clears the field and does nothing | The server was added | B2 (S3) |
| AG22 | Agents header and Settings > Layout > "Agent workspace mode" (Briefing Hub / Minimal Stream / Operator Console) | `Agents.tsx:1463-1489`; `SettingsDialog.tsx:293-318,338` | Three layouts of the same unreal content | A useful choice | C (one layout until the content is real) |

### Diary

| # | screen > element | file:line | what it shows | assumes | class |
|---|---|---|---|---|---|
| DI1 | Diary > calendar dots and "Browse" months | `Diary.tsx:13-14,30,87-92`; `mock.ts:147` | Dots on days 3, 7, 11, 14, 19, 22, 25, 27 of the current month; "November 2026 / 14 entries, October 21, September 18"; the month links go to `#/diary` (nowhere) | My diary history | A (`GET /api/diary/source` gives `months[{id,label}]`; `GET /api/diary/today?month=`; `GET /api/diary/exchanges?day=`) |
| DI2 | Diary > entry box, "Save entry" and "Reflect on this" | `Diary.tsx:104-127` | A large inviting text box whose text is thrown away; both buttons disabled; honest line "Not saved". | A place to write | A (classic saves through `streamChat({spaceId:'diary'})`, `api.ts:837`, or `POST /api/diary/local-exchange`; not trivial). Until then C: hide the page and link to the classic Diary |
| DI3 | Diary > inspector "Agent read permission: Off" and "Stored as diary/YYYY/MM/DD.md" | `Diary.tsx:58,77,83` | Static privacy claim and an invented file path | A true statement about my privacy | A (`GET/POST /api/diary/context`, `DiaryView.tsx:78,88`; `GET /api/diary/storage-status`). Privacy wording must come from the server |

### Projects

| # | screen > element | file:line | what it shows | assumes | class |
|---|---|---|---|---|---|
| PR1 | Project > "Vault" tab (file tree, editor, Links, Backlinks, Graph, "Inbox 1") | `mock.ts:117`; `Projects.tsx:211-295,343-365,401-427` | 4 sample notes (KV offload, MODELHOST, llama.cpp router, a journal). The editor accepts typing that is kept only in memory. Footer: "Plain Markdown in pages/kv-offload.md. Opens in Logseq or Obsidian too." Inbox badge "1" is a literal. | My project's notes | B2 (no vault route in `api.ts`). The project's real files are on Home > Context |
| PR2 | Vault > Inbox "Researcher proposes 3 changes": Approve / Reject / Undo | `mock.ts:136`; `Projects.tsx:297-340` | Buttons flip local text "Change approved" | I approved an agent's edit | B2 (S4) + C |
| PR3 | Project Home > Instructions, Memory, Context cards (**closed 2026-11-29: instructions and memory are editable, Context is the Files card with upload, delete and folder import; `ProjectCards.tsx`, `ProjectFiles.tsx`**) | `Projects.tsx:147-170` | Read-only. Instructions say "Add them in the classic project page". No add/upload | I can edit these here | A (`POST /api/projects/:id/config` with `instructions`/`memories`, `saveProjectConfig` `api.ts:455`; `uploadProjectFile`, `planFolderImport`) |

### Engine

| # | screen > element | file:line | what it shows | assumes | class |
|---|---|---|---|---|---|
| EN1 | Models > Model card (inspector) | `mock.ts:156`; `Engine.tsx:30-66` | Same sample table for every model (temperature 0.7, top_p 0.8, ctx 262144); override boxes accept text and save nothing. A "Preview" note says so. | This model's real settings | A (size, context and status are already in `InstalledModel`; `GET /api/sampling-settings`, `GET /api/models/estimate?model=`, `GET /api/models/calibration?model=`; classic `ConfigureTab`) |
| EN2 | Downloads > search box and 3 results | `mock.ts:170`; `Engine.tsx:105-118` | Search box with no handler; "unsloth/Flash-Next-GGUF Q8_0 9.1 GB, Fits GPU0"; disabled Download | Search Hugging Face and download | A (`GET /api/model-manager/search/repo?repo=`, `POST /api/model-manager/downloads`; administrators only; `DownloadTab.tsx:65,105`) |
| EN3 | Downloads > "Active" (2 progress bars, 62% and 8%) | `mock.ts:165`; `Engine.tsx:119-131` | Fake progress with disabled Pause and Cancel | A download is running | A (`GET /api/model-manager/downloads` returns `jobs`; `POST downloads/{id}/cancel`; `DownloadTab.tsx:73,208`) |
| EN4 | Auto-tune tab (3 candidate cards, 5 steps, log text, "Start auto-tune", "Revert to last config") | `mock.ts:176`; `Engine.tsx:137-198` | Looks like a tune in progress. The start dialog says "Host MODELHOST, both B50 GPUs. About 25 minutes" (the owner's hardware, shown to everyone). Confirming prints "Preview only: no run was started." | A tune is running or I can start one | A (`GET /api/models/autotune?model=`, `POST /api/models/autotune` plus `/cancel`, `/resume`, `/clear`, `/settings`, `/untuned`; `AutoTune.tsx:87,101,152`, `OverviewTab.tsx:117,128`) |
| EN5 | Machines tab (MODELHOST card, GPU0 13.1/16 GB, GPU1 11.4/16 GB, 4 "part" selects) | `mock.ts:184`; `Engine.tsx:202-232` | Invented machine and memory bars; selects are uncontrolled and change nothing | My computers and what runs on them | A (`GET/POST /api/models/machines`, administrators only, `machines/api.ts:53`; `GET /api/models/assignments`, `assignments.ts:43`; live memory from `GET /api/stats`) |
| EN6 | Usage tab (8 stat tiles and a 20-week heatmap) | `mock.ts:196-209`; `Engine.tsx:236-266` | "4,812 messages, 6.1 M tokens, 93 active days, 21-day streak, 318 agent runs, 41.2 tok/s, 88% local"; the heatmap comes from a modulo formula | My usage | A (`GET /api/usage`: `allTime.replies`, `allTime.output`, `activeDays`, `longestStreak`, `days[]` for the heatmap, `models[0]`). "Agent runs", "Avg tok/s" and "Local share" have no source: drop those tiles |

## Counts

49 elements.

| class | count | rows |
|---|---|---|
| A, wire now | 17 | S4 S5 S6 S7 CH3 CH6 AG7 DI1 DI2 DI3 PR3 EN1 EN2 EN3 EN4 EN5 EN6 |
| B1, route exists behind the Agents switch | 8 | S3 AG1 AG2 AG3 AG11 AG13 AG15 AG16 |
| B2, needs backend | 15 | S1 S2 CH5 CH7 AG4 AG5 AG12 AG14 AG17 AG18 AG19 AG20 AG21 PR1 PR2 |
| C, hide or reword | 9 | S8 CH1 CH2 CH4 AG6 AG8 AG9 AG10 AG22 |

By screen: Shell and Settings 8, Chat 7, Agents 22, Diary 3, Projects 3, Engine 6.
Hide now (B2 + C): 24 rows, plus the B1 rows while the switch is off (8): 32 of 49.
Sample-only content that stays visible after the Agents switch goes ON: AG6, AG8, AG9, AG10, AG12, AG13, AG15 (panes), AG17, AG18, AG19, AG20, AG21, AG14. That is 13 rows.

Dead code: `data/mock.ts` exports 5 names no file imports (`ENGINE_DEFAULT_MODEL`, `RECENT_CHATS`, `PINNED_PROJECTS`, `NEEDS_YOU`, `NEEDS_YOU_COUNT`); `EFFORTS` is also shadowed by a real list in `ModelPicker.tsx:21`. Delete when the rows above go.

## Checked and real (not placeholders)

Sign-in; Chat send, stream, Stop, Retry, Regenerate, Edit and re-run, variants, tool Approve/Allow/Deny (`decideToolApproval`), routing "Keep local / Send to cloud", Web chip, project-only model and effort picker; Rail chat list (pin, rename, move, export, archive, delete, text search); Projects library, create, delete, project home chat list and composer; Engine telemetry strip and the Models table; Agents "Live code tasks" and Access > "Tools this account can use" (marked Live); with the switch ON the Feed, Tasks, Run brief now, Pause, Stop all, Dismiss, away summary, header counts; Settings Account, Integrations (read), Privacy, Engine panes; Appearance and Layout (local preferences).

## What a brand-new user sees, per screen (no data)

- **Sign-in**: password only. Setup, passkey and invitation are on the classic page, so a new person must leave v2 first.
- **Chat home**: a greeting, the composer, then three suggestions about a HomeLab, meal plans and a Wi-Fi mesh (CH1). A "Chat | Agent" switch that is not a switch (CH2). Two pills top right, "Engine" and "Remote Browser". Rail says "No chats yet", a bare "Projects +" heading and five destinations. Nothing says what to do first.
- **Agents** (production default, switch OFF): a banner full of jargon ("no agent runner, scheduler, daily brief or notifications"), then 7 invented cards, a "While you were away" recap, 4 "need you" counters and sample channels. It looks like a busy, populated life that is not theirs. Tasks shows 7 invented tasks, and the member sees "Code tasks are shown to administrators only". Outputs and Access look real with switches and green dots. With the switch ON and no data: "No updates yet…" and Run brief now, which is honest, but Scheduled routines, Outputs and Access still show the sample.
- **Projects**: the best empty state ("No projects yet. Create one to group chats, instructions and files."). Opening a project, "Vault" shows four sample notes.
- **Diary**: looks used (dots on 8 days, three months of entries), has an empty text box, and cannot save.
- **Engine**: the live strip and Models table are real ("No models installed yet." gives no next step). The other four tabs show a made-up machine, downloads at 62%, and a tune in progress.
- **Settings**: real, but opens on Appearance with 12 look-and-feel choices; accounts, models and privacy are further down; Members are not in v2.

## Top 10 worst offenders

Ranked by how early a new user meets it, how real it looks, and whether it claims a result that did not happen.

| rank | offender (rows) | class | why |
|---|---|---|---|
| 1 | Agents composer invents a run: harness picker, canned HomeLab plan, fake write approval, "Open the gate" (AG6, AG9, AG10) | C | Looks like the headline feature, and it is fake even when the backend is ON |
| 2 | Connectors flip to "Connected" and "Add MCP server" does nothing (AG20, AG21) | B2 (A for Drive/Nextcloud) | The button claims success with no connection |
| 3 | Access rules, 8 switches with safety promises, and subscriptions marked "connected" (AG18, AG19) | B2 + C | Unbacked privacy claims ("never sends without you", "never in model context") and invented account links |
| 4 | Chat home: owner-life suggestions and a Chat/Agent switch that is a link (CH1, CH2) | C | It is the first screen every new user sees |
| 5 | Scheduled routines and three fake agents, visible even when the switch is ON; the rail "Scheduled" shortcut leads here (AG12, S2) | B2 | Real-looking switches; nothing can be scheduled |
| 6 | Feed samples, "While you were away", and Approve/Deny that 404 (AG1, AG2, AG4, S3) | B1 / B2 | The first Agents view reads as someone else's busy day; approvals can never work yet |
| 7 | Diary: fake history, invented privacy and file-path claims, an unsavable writing box (DI1, DI2, DI3, S5) | A | A person could write an entry and lose it; the privacy line is not from the server |
| 8 | Vault and Inbox: sample notes, editable text kept only in memory, "Change approved" (PR1, PR2) | B2 | Claims an agent edit was approved |
| 9 | Engine downloads at 62%, auto-tune "running", made-up machine and usage numbers (EN2 to EN6) | A | Every one has a working classic route; a fake run next to a real strip is hard to tell apart |
| 10 | Remote browser, in four places: pill, Feed button, inspector tab with a fake Snapshot, Access "Chromium sandbox" (S1, AG5, AG14, AG18) | B2 + C | One unbuilt feature, repeated four times, with a button that claims a capture |

## Suggested order of work (no code in this task)

1. Hide all B2 and C rows in one pass (about 24 elements, mostly deletions). This alone removes the placeholder feel.
2. Wire the A rows in value order: Engine Usage, Machines, Downloads, Auto-tune (routes proven, admin-only); Diary read side; Rail project rows; Diary tab visibility; Project instructions and memories.
3. When the Agents switch goes ON: B1 rows (run detail, away summary, brief), and drop all sample branches (`live ? … : FEED/TASKS/AWAY`) so sample data cannot return.
