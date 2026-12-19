'use strict';
const projectOperations = require('./project-operations.cjs');
// ── Projects: the per-user store and everything that changes it ───────────
// A project is instructions, files, memories and a model; its chats are
// history keys. This module owns the accessors (getProject, the chat metas,
// the free-chat list, the transcript files) and the source pipeline: the
// project folder in the user's storage, the per-project source lock and the RAG
// bookkeeping. A project's create and delete and a chat's delete are the Rust
// front's (rust-project-lifecycle.cjs, rust-projects.cjs); none of them runs here.
//
// PROJECTS and FREE_CHATS are the request-scoped array views index.cjs
// builds over the current workspace; everything else is injected so the
// store can be exercised with fakes (projects.test.cjs).

/**
 * @param {object} deps
 * @param {object} deps.fs
 * @param {object} deps.path
 * @param {object} deps.rag
 * @param {object} deps.storageClient
 * @param {object} deps.documentSources
 * @param {object} deps.authService
 * @param {() => object} deps.currentWorkspace
 * @param {object[]} deps.PROJECTS       request-scoped view of the workspace's projects
 * @param {object[]} deps.FREE_CHATS     request-scoped view of the workspace's free chats
 * @param {string} deps.PROJECT_ROOT_FOLDER
 * @param {(storage, connection, root, project) => Promise<string>} deps.createProjectFolder
 * @param {(userId:string, projectId:string, name:string, text:string, options:object) => Promise<object>} [deps.nativeTextWrite]
 *   the front's text write (NOEVIA_RUST_PROJECT_WRITE=1); null keeps writeProjectTextFile's own path
 * @param {(userId:string) => void} [deps.onProjectsChanged]  workspace.cjs's nudge (the chat vault
 *   mirror) when a refresh took in another writer's change
 */
function createProjectStore({
  fs, path, rag, storageClient, documentSources, authService, currentWorkspace,
  PROJECTS, FREE_CHATS, PROJECT_ROOT_FOLDER, createProjectFolder,
  onProjectsChanged = () => {},
  nativeTextWrite = null,
}) {
  // ── Projects config: instructions, files, memories, model ─────────────────

  function saveProjects(projects) {
    currentWorkspace().assertActive?.();
    for (const project of projects) require("./instruction-skills.cjs").reconcile(project);
    currentWorkspace().projects = Array.from(projects);
    return currentWorkspace().saveProjects();
  }

  // #1914: what may only happen once the list change before it is on disk (a history file, a RAG
  // index, a document's originals removed). Through the Rust project store a save is written later;
  // `fn` then runs once every save of this workspace asked so far is written, and not at all if one
  // failed (the promise rejects with that failure; memory is read again from disk). Without the
  // store, or with nothing in flight, it runs now, as before.
  function whenSaved(fn) {
    const workspace = currentWorkspace();
    const pending = workspace.pendingStoreWrites ? workspace.pendingStoreWrites() : null;
    const failed = () => (workspace.storeFailed ? workspace.storeFailed() : null);
    if (!pending) { const f = failed(); if (f) return Promise.reject(f); return fn(); }
    return pending.then(() => { const f = failed(); if (f) throw f; return fn(); });
  }
  /** whenSaved for a step whose caller does not wait: a skipped step is logged, never thrown. */
  function afterSaved(fn, what) {
    let r;
    try { r = whenSaved(fn); } catch (err) { console.warn(`[projects] ${what} failed:`, err.message); return; }
    if (r && typeof r.then === 'function') r.catch((err) => console.warn(`[projects] ${what} skipped: the list change was not saved (${err.message})`));
  }

  function getProject(id) {
    if (currentWorkspace().revoked) return null;
    const project = PROJECTS.find((p) => p.id === id) || null;
    // One-time self-heal for a standalone chat's shadow context project created before #352 was
    // fixed: it always inherited Diary's routing:'manual' template, with no person ever choosing
    // it (a real choice is only ever recorded by the routing PATCH, which now also sets
    // routingChosen). Once healed, or once a person picks a routing explicitly, this never
    // reruns — routingChosen is set either way.
    if (project && !project.routingChosen && project.routing === 'manual' && typeof project.id === 'string' && project.id.startsWith('cowork-chat-context-')) {
      project.routing = 'auto';
      currentWorkspace().saveProjects();
    }
    if (project && require('./instruction-skills.cjs').reconcile(project)) currentWorkspace().saveProjects();
    return project;
  }

  // Chats are history keys; each project holds ordered chat metadata.
  // Self-heal orphaned placeholder entries: a bare chat-id string (or any
  // non-object) can land in chats[] if the follow-up POST /chats never fires
  // (tab closed mid-send). Every path that hands chat metas to a client must go
  // through this — the client spreads these into objects and reads .title, so a
  // bare string reaches the sidebar as a title-less record and throws, blanking
  // the whole app. The next saveChats drops them from disk for good.
  function sanitizeChats(chats) {
    return (chats || []).filter((c) => c && typeof c === 'object' && typeof c.id === 'string');
  }

  // Each meta: { id, title, updatedAt } — the title is the first user message.
  function loadChats(projectId) {
    const p = getProject(projectId);
    if (!p) return [];
    return sanitizeChats(p.chats);
  }

  function saveChats(projectId, chats) {
    const p = getProject(projectId);
    if (!p) return [];
    const lists = require('./chat-lists.cjs');
    const elsewhere = chatIdsElsewhere(p.id);
    p.chats = lists.mergeChats(p.chats, chats, lists.readTombstones(currentWorkspace().dir), elsewhere);
    saveProjects(PROJECTS);
    // The incoming ids the elsewhere-dedupe dropped (#765), so a stale tab learns to refresh.
    return lists.skippedElsewhere(chats, elsewhere);
  }

  // Chat ids held by any list of this workspace other than `listId` (a project id, or null for
  // the free list). A whole-list save skips these, so a stale tab cannot resurrect a moved chat
  // into its old list (#755). Request-scoped: PROJECTS and FREE_CHATS are the caller's own.
  function chatIdsElsewhere(listId) {
    const ids = new Set();
    if (listId !== null) for (const c of FREE_CHATS) if (c && typeof c.id === 'string') ids.add(c.id);
    for (const proj of PROJECTS) if (proj && proj.id !== listId) for (const c of proj.chats || []) if (c && typeof c.id === 'string') ids.add(c.id);
    return ids;
  }

  // Free (non-project) chat metas — persisted server-side so recent chats
  // survive across browsers/devices (localStorage was the only home before).
  // #778 routing flags on a chat's meta, set by a chat turn after its route choice (which can
  // wait a long time). The workspace's lists were read when the turn started; while the Rust
  // front saves the lists (M4), it may have changed this chat meanwhile (a new title, or the chat
  // itself first saved there), so both coordinated files are read again first and only the flags
  // are changed on what is on disk now (sbstndalton/noevia#1426).
  function setChatFlags(projectId, chatId, patch) {
    return applyChatMeta(projectId, chatId, (meta) => { Object.assign(meta, patch); return true; });
  }

  // #1426/#1785/#1917: a chat turn's change to one meta (its routing flags, its generated title),
  // made after the turn's long wait: both coordinated files are read again first and only that meta
  // changes. The turn streams, so it cannot be told a save failed: through the Rust project store
  // the change is applied to the live view of the account (`current()`: a view dropped after a
  // failed save is replaced by one read from disk) and, if its save fails, applied once more to
  // the view read again after that failure. `change(meta)` returns whether it changed the meta.
  function applyChatMetaWithSave(projectId, chatId, change, retried = false) {
    const held = currentWorkspace();
    const workspace = typeof held.current === 'function' ? held.current() : held;
    const projectsChanged = workspace.projectsFile ? workspace.projectsFile.refresh(workspace.projects) : false;
    const freeChanged = workspace.freeChatsFile ? workspace.freeChatsFile.refresh(workspace) : false;
    if (projectsChanged || freeChanged) onProjectsChanged(workspace.userId);
    const project = projectId ? (workspace.projects || []).find((p) => p && p.id === projectId) : null;
    if (project && workspace === held) getProject(projectId); // its self-heal, as before
    const list = projectId ? project?.chats : workspace.freeChats;
    const meta = Array.isArray(list) ? list.find((c) => c && c.id === chatId) : null;
    if (!meta || !change(meta)) return { applied: false, pending: null };
    let saved;
    if (projectId) { for (const p of workspace.projects) require('./instruction-skills.cjs').reconcile(p); saved = workspace.saveProjects(); }
    else saved = workspace.saveFreeChats();
    let pending = null;
    if (saved && typeof saved.then === 'function') {
      pending = retried
        ? saved.catch(() => undefined)
        : saved.catch(() => {
            let fresh;
            try { fresh = typeof workspace.current === 'function' ? workspace.current() : workspace; } catch { return; } // #1919: account gone
            // The held view's current() is now the one read again: the retry applies there.
            if (fresh !== workspace) return applyChatMetaWithSave(projectId, chatId, change, true).pending;
          });
    }
    return { applied: true, pending };
  }

  function applyChatMeta(projectId, chatId, change, retried = false) {
    return applyChatMetaWithSave(projectId, chatId, change, retried).applied;
  }

  // #3418/#3836: a server-created project chat starts with placeholder 'New task'; treat it as replaceable
  // for project chats (matching Rust chat_saves.rs), never for free chats.
  const PROJECT_CHAT_PLACEHOLDER = 'New task';
  function isReplaceableTitle(chatTitle, currentTitle, firstMessage, projectId) {
    return chatTitle.isDerivedTitle(currentTitle, firstMessage)
      || (!!projectId && currentTitle === PROJECT_CHAT_PLACEHOLDER);
  }

  // #1785: a title generated after the chat's first reply. Same re-read as setChatFlags; the title is changed only
  // while the stored one is still derived from the first message (or missing), so a name the person gave wins.
  function setChatTitle(projectId, chatId, title, firstMessage) {
    if (typeof title !== 'string' || !title.trim()) return false;
    const chatTitle = require('./chat-title.cjs');
    return applyChatMeta(projectId, chatId, (meta) => {
      if (!isReplaceableTitle(chatTitle, meta.title, firstMessage, projectId)) return false;
      meta.title = title.trim().slice(0, chatTitle.TITLE_MAX);
      return true;
    });
  }

  // #3546: async variant that waits for saveProjects()/saveFreeChats() persistence (and retry)
  // before resolving, so /internal/chat/native/title-save and chat.cjs do not close the response
  // before the generated title is on disk.
  async function setChatTitleAsync(projectId, chatId, title, firstMessage) {
    if (typeof title !== 'string' || !title.trim()) return false;
    const chatTitle = require('./chat-title.cjs');
    const { applied, pending } = applyChatMetaWithSave(projectId, chatId, (meta) => {
      if (!isReplaceableTitle(chatTitle, meta.title, firstMessage, projectId)) return false;
      meta.title = title.trim().slice(0, chatTitle.TITLE_MAX);
      return true;
    });
    if (pending) await pending;
    return applied;
  }

  // #1785: whether a chat still carries the title derived from its first message (or has no saved meta yet), so a
  // generated title may still replace it. A chat whose first reply was stopped stays auto-named until a reply completes.
  function chatAutoNamed(projectId, chatId, firstMessage) {
    const list = projectId ? getProject(projectId)?.chats : FREE_CHATS;
    const meta = Array.isArray(list) ? list.find((c) => c && c.id === chatId) : null;
    return !meta || isReplaceableTitle(require('./chat-title.cjs'), meta.title, firstMessage, projectId);
  }

  function saveFreeChats(list) {
    currentWorkspace().freeChats = Array.from(list);
    currentWorkspace().saveFreeChats();
  }

  // ── History reads (JSON per space; the Rust store writes it) ───────────────

  function historyPath(spaceId) {
    const safe = require('./chat-lists.cjs').safeChatId(spaceId);
    // Every id that sanitizes to nothing would share one file.
    if (!safe) throw Object.assign(new Error('invalid chat id'), { status: 400 });
    return currentWorkspace().historyPath(safe);
  }

  function readHistory(spaceId) {
    try {
      return JSON.parse(fs.readFileSync(historyPath(spaceId), 'utf8')).history || [];
    } catch {
      return [];
    }
  }

  // sbstndalton/noevia#1071 slice 4: no writeHistory. The transcript is written by the Rust store
  // only (workspace.transcripts, project-store-client.cjs transcriptsFor).

  /** Create this project's folder, returning its path, or null when there is no
   *  browsable storage to put it in. Never throws: a project must still be
   *  creatable when storage is down or unconfigured. */
  async function ensureProjectFolder(project) {
    return (await ensureProjectFolderDetailed(project)).folder;
  }

  /** ensureProjectFolder with the reason it failed (#849): `{ folder }` on success, otherwise
   *  `{ folder: null, loginRejected }` where loginRejected is true when the storage server
   *  refused the saved login (401/403), so a caller can say that instead of a generic failure.
   *  Never throws. */
  async function ensureProjectFolderDetailed(project) {
    let connection;
    try {
      connection = authService.getStorage(currentWorkspace().userId, true);
    } catch {
      return { folder: null, loginRejected: false, failure: null };
    }
    if (!storageClient.isBrowsable(connection)) return { folder: null, loginRejected: false, failure: null };
    try {
      return { folder: await createProjectFolder(storageClient, connection, PROJECT_ROOT_FOLDER, project), loginRejected: false, failure: null };
    } catch (err) {
      console.warn(`[projects] could not create folder for project ${project.id}: ${String((err && err.message) || err)}`);
      // #1428: the failure kind rides along, so the caller says "throttled" or "timed out" rather than
      // a generic failure; loginRejected stays for callers that only ask about the login.
      const failure = typeof storageClient.storageFailure === 'function' ? storageClient.storageFailure(err) : null;
      return { folder: null, loginRejected: typeof storageClient.refusedLogin === 'function' && storageClient.refusedLogin(err), failure };
    }
  }

  // Serialize source operations within one authenticated project. Config edits
  // and deletion can still happen while waiting; recheck ownership before commit.
  //
  // Keyed by tenant + project id, not by the project object: the workspace's project list is
  // rebuilt from disk and by saves, and a lock keyed by object identity would let an upload
  // holding the old object race one that fetched the new object for the same project (#217).
  // A nested call for a key this async context already holds runs inline (re-entrant) rather
  // than queueing behind itself, which would deadlock.
  const sourceOperations = new Map(); // key -> promise tail
  const heldSourceLocks = new (require('node:async_hooks').AsyncLocalStorage)();
  function sourceLockKey(project) {
    const workspace = currentWorkspace();
    return JSON.stringify([String(workspace?.userId ?? workspace?.dir ?? ''), String(project?.id ?? '')]);
  }
  //
  // noevia#2798: an operation holds its marker (project-operations.cjs) from its start until its saves
  // settled, so the front's cleanups leave what it wrote and has not recorded yet. `{ front: true }`
  // is an operation the front does entirely (NOEVIA_RUST_PROJECT_WRITE): core writes no file then, so
  // it holds no marker and runs no cleanup of its own; the front cleans up at its end, under its lock.
  async function withSourceLock(project, operation, { front = false } = {}) {
    if (!project || typeof project.id !== 'string' || !project.id) throw new Error('withSourceLock needs a project with an id');
    const key = sourceLockKey(project);
    const held = heldSourceLocks.getStore();
    if (held && held.has(key)) { currentWorkspace().assertActive?.(); return operation(); }
    const previous = sourceOperations.get(key) || Promise.resolve();
    const next = previous.catch(() => {}).then(() => heldSourceLocks.run(new Set([...(held || []), key]), async () => {
      const workspace = currentWorkspace();
      workspace.assertActive?.();
      const release = front || typeof workspace.dir !== 'string' ? null : projectOperations.hold(workspace.dir, project.id);
      try { return await operation(); }
      finally { if (release) releaseWhenSaved(release); }
    }));
    sourceOperations.set(key, next);
    try { return await next; }
    finally {
      if (sourceOperations.get(key) === next) {
        sourceOperations.delete(key);
        if (!front) pruneDocuments(project);
      }
    }
  }
  /** The marker goes once the list changes of the operation are on disk (or failed to be). */
  function releaseWhenSaved(release) {
    let settled;
    try { settled = whenSaved(() => {}); } catch { settled = null; }
    if (settled && typeof settled.then === 'function') settled.then(release, release);
    else release();
  }
  // #1914: removes files only once the list they are pruned against is on disk (whenSaved).
  function pruneDocuments(project) {
    afterSaved(() => pruneDocumentsNow(project), `document cleanup for ${project && project.id}`);
  }
  function pruneDocumentsNow(project) {
    if (sourceOperations.has(sourceLockKey(project))) return;
    // Track R14: a front-side text write whose outcome is unknown may still be storing its original;
    // this cleanup would delete it as unlisted. The next source operation's cleanup runs as usual.
    if (unconfirmedTextWrites.delete(sourceLockKey(project))) return;
    const workspace = currentWorkspace();
    // noevia#2798 (project-operations.cjs): list what may go, skip while another operation (the
    // front's) holds a marker, then take in the list as it is on disk. A save still queued here means
    // this view cannot be brought up to date now: the next operation's cleanup runs instead.
    let present = null, origins = null;
    if (typeof workspace.dir === 'string') {
      const listed = (at) => projectOperations.present(at);
      try {
        origins = {
          d: typeof documentSources.directory === 'function' ? documentSources.directory(workspace, project.id) : null,
          u: require('./uploads.cjs').directory(workspace, project.id),
          a: typeof workspace.assetDir === 'function' ? workspace.assetDir(project.id) : null,
        };
        present = {
          documents: origins.d ? listed(origins.d) : null,
          uploads: listed(origins.u),
          assets: origins.a ? listed(origins.a) : new Set(),
        };
      } catch (err) { console.warn('[documents] cleanup failed:', err.message); return; }
      if (projectOperations.busy(workspace.dir, project.id)) return;
    }
    if (typeof workspace.pendingStoreWrites === 'function' && workspace.pendingStoreWrites()) return;
    // Taken before the list is read: a record the front saves after it puts the cleanup's files back.
    const readAt = present ? projectOperations.listStamp(workspace.dir) : undefined;
    try { if (workspace.projectsFile && Array.isArray(workspace.projects)) workspace.projectsFile.refresh(workspace.projects); }
    catch (err) { console.warn('[documents] cleanup skipped: the project list could not be read:', err.message); return; }
    // The live record for this id, not the (possibly superseded) object the caller held: a
    // rebuilt project list must not make a stale reference look deleted and prune everything.
    const live = (workspace.projects || []).find((p) => p && p.id === project.id) || { id: project.id, files: [] };
    const victims = [];
    try { documentSources.prune(workspace, live, present && present.documents ? { names: present.documents, victims } : undefined); }
    catch (err) { console.warn('[documents] cleanup failed:', err.message); }
    try { require('./uploads.cjs').prune(workspace, live, present ? { uploads: present.uploads, assets: present.assets, victims } : undefined); }
    catch (err) { console.warn('[uploads] cleanup failed:', err.message); }
    if (present) {
      try { projectOperations.removeUnlessBusy(workspace.dir, project.id, victims, readAt, origins); }
      catch (err) { console.warn('[documents] cleanup failed:', err.message); }
    }
  }
  const changedInStorage = (stored) => `"${stored}" changed in storage since noevia last read it (it was edited, moved or deleted there, or storage is now a different account). Nothing was saved. Sync this project's Sources first, then try again.`;
  // #655: each way the pre-write check can fail says what actually happened. "Changed in storage,
  // sync first" is only true for a missing file or different bytes; for the rest a sync would not help.
  const editRefusal = (stored, err) => {
    const code = err && err.code, upstream = err && err.upstream;
    if (code === 'unsupported') return `"${stored}" cannot be edited in place: in-place edits are not supported on this storage type (only WebDAV / Nextcloud). Nothing was saved. Use project_create_file to write a new file instead.`;
    if (code === 'folder') return `"${stored}" is a folder in storage, not a file, so it cannot be edited. Nothing was saved.`;
    if (upstream === 401 || upstream === 403) return `Storage refused the sign-in while checking "${stored}" (${upstream}), so it was not edited. Nothing was saved. Reconnect storage in Settings → Storage and try again.`;
    if (upstream === 404 || (err && err.status === 404)) return changedInStorage(stored);
    return `Storage is unavailable right now, so "${stored}" could not be checked before editing. Nothing was saved. Try again in a moment.`;
  };
  /** Before an in-place edit of a stored file (#648): the file must still exist in storage with
   *  exactly the bytes noevia holds (sha256 === attachment.id), and the server must report an
   *  ETag, which the write is made conditional on. Without one a change landing between this
   *  check and the PUT would be overwritten, so the edit is refused (as the front's folder sweep
   *  refuses a DELETE without one). Returns the ETag; throws otherwise. */
  async function confirmStoredVersion(connection, stored, current) {
    if (!current || !current.attachment || !/^[a-f0-9]{64}$/.test(String(current.attachment.id || ''))) throw new Error(changedInStorage(stored));
    let version, remoteBytes;
    try {
      version = await storageClient.fileVersion(connection, stored);
      if (!version.exists) throw new Error('missing');
      remoteBytes = await storageClient.readBinaryFile(connection, stored);
    } catch (err) {
      throw new Error(err && err.message === 'missing' ? changedInStorage(stored) : editRefusal(stored, err));
    }
    const digest = require('node:crypto').createHash('sha256').update(remoteBytes).digest('hex');
    if (digest !== current.attachment.id) throw new Error(changedInStorage(stored));
    if (!version.etag) throw new Error(`"${stored}" cannot be edited in place: this storage server does not report file versions (ETags), so noevia cannot make sure a change made there meanwhile is not overwritten. Nothing was saved. Use project_create_file to write a new file instead.`);
    return version.etag;
  }
  // One write path for server-authored project text files (MCP writes), the
  // same one a browser upload takes: the file lands in the project's storage folder and is
  // re-indexed identically.
  //
  // An in-place edit (#648) passes `expectName`, the stored name of the file it read, and
  // `expectContent`, the text it read. The destination is otherwise recomputed from the storage
  // connection as it is now, so with storage disconnected an upload stored at
  // `<folder>/Text/notes.md` would be written as a second, local `notes.md` (and the reverse once
  // storage is connected). So an edit is refused, with nothing written anywhere, unless the
  // destination is exactly `expectName` and that file still holds `expectContent`.
  //
  // `expectAttachment` is the attachment id (the SHA-256 of the stored bytes) of the file the edit
  // was planned against, or null for a legacy file with no attachment record. The project folder
  // is a synced source, so noevia's copy can be older than storage: someone may have changed,
  // moved or deleted the file in Nextcloud since the last sync, or storage may now be another
  // account's. So for a stored file the edit also reads it back from storage first and refuses
  // unless it still exists with exactly those bytes, then writes with If-Match on the ETag it saw,
  // so a change landing in between is refused by the server (412) instead of overwritten.
  //
  // `adoptTo` (#687) is set for a plain-named file noevia keeps itself (added in the Create-project
  // dialog before it stored files, or uploaded while storage was disconnected) in a project whose
  // storage is connected: the edit moves it into the project folder, at exactly `adoptTo`, the path
  // the approval card showed. The folder is created then if it does not exist yet (as any first
  // upload does); the write is refused if the destination is anything but `adoptTo`, if storage is
  // not connected, or if something already exists at `adoptTo` in storage (checked first, and the
  // PUT is create-only with If-None-Match, so a file appearing in between is not overwritten).
  // `adoptAccount` is the storage account (project-edit-target.storageAccount) the move was approved
  // for; with any other account connected now the write is refused.
  // Projects (source-lock keys) whose last front-side text write was not confirmed (see pruneDocumentsNow).
  const unconfirmedTextWrites = new Set();
  function writeProjectTextFile(project, name, text, { expectName, expectContent, expectAttachment, adoptTo, adoptAccount } = {}) {
    // Track R14 (NOEVIA_RUST_PROJECT_WRITE=1): the front does the whole write; core keeps its own
    // lock around it so its other source operations still wait, then re-reads the lists the front wrote.
    if (nativeTextWrite) {
      const given = { expectName, expectContent, expectAttachment, adoptTo, adoptAccount };
      const options = {};
      for (const key of Object.keys(given)) if (given[key] !== undefined) options[key] = given[key];
      return withSourceLock(project, async () => {
        const workspace = currentWorkspace();
        // The front wrote projects.json: take it in before anything here reads the list (the cleanup
        // after the lock prunes uploads by it). A refresh is skipped while one of this workspace's
        // own saves is queued, so those settle first; a refresh that fails never turns a landed
        // write into an error.
        const settle = async () => {
          let settled = false;
          for (let i = 0; i < 5; i += 1) {
            const pending = typeof workspace.pendingStoreWrites === 'function' ? workspace.pendingStoreWrites() : null;
            if (!pending) { settled = true; break; }
            try { await pending; } catch { /* the workspace logs and drops its failed save */ }
          }
          // Still queued: the refresh below is skipped, and the queued save merges the front's list in.
          if (!settled) console.warn('[projects] saves were still queued after a text write; the project list is taken in by the next one');
          try { workspace.refreshChatLists?.(); } catch (err) { console.warn('[projects] could not take in the project list after a text write:', err.message); }
        };
        let file;
        try { file = await nativeTextWrite(workspace.userId, project.id, name, text, options); }
        catch (err) {
          await settle();
          if (err && err.code === 'TEXT_WRITE_UNKNOWN') {
            unconfirmedTextWrites.add(sourceLockKey(project));
            const what = typeof options.adoptTo === 'string' && options.adoptTo ? options.adoptTo : typeof options.expectName === 'string' && options.expectName ? options.expectName : name;
            throw new Error(`noevia's project store did not confirm saving "${what}", so noevia cannot tell whether it was saved. Outcome unknown: sync this project's Sources to check whether it was saved before trying again.`);
          }
          throw err;
        }
        await settle();
        return file;
      }, { front: true });
    }
    return withSourceLock(project, async () => {
      if (getProject(project.id) !== project) throw new Error('the project changed while writing; nothing was saved');
      const uploads = require('./uploads.cjs');
      const bytes = Buffer.from(text, 'utf8');
      uploads.validate(name, bytes);
      const edit = expectName !== undefined;
      let current = null;
      if (edit) {
        if (typeof expectName !== 'string' || !expectName) throw new Error('an edit must name the stored file it changes; nothing was saved');
        current = (project.files || []).find((f) => f && f.name === expectName);
        if (!current) throw new Error(`"${expectName}" is no longer in this project; nothing was saved`);
        if (expectContent !== undefined && String(current.content || '') !== expectContent) throw new Error(`"${expectName}" changed while this edit was being made; nothing was saved. Read it again and retry.`);
        // Same stored version as planned, and still fully read text: a sync that re-read the file
        // (new bytes, or now partial) in between means the plan is stale.
        const currentId = current.attachment ? current.attachment.id : null;
        if (currentId !== (expectAttachment === undefined ? null : expectAttachment) || (current.attachment && current.attachment.state !== 'ready')) {
          throw new Error(`"${expectName}" changed since this edit was prepared; nothing was saved. Sync this project's Sources, read it again and retry.`);
        }
      }
      const connection = authService.getStorage(currentWorkspace().userId, true);
      const remote = storageClient.isBrowsable(connection) ? connection : null;
      let ifMatch, ifNoneMatch;
      const adopt = edit && adoptTo !== undefined;
      if (adopt) {
        if (typeof adoptTo !== 'string' || !adoptTo || current.source || current.name.includes('/') || current.name !== name) throw new Error(`"${expectName}" cannot be moved into the project folder; nothing was saved`);
        if (!remote) throw new Error(`"${expectName}" was to be saved as "${adoptTo}" in this project's storage, which is not connected right now, so nothing was saved. Reconnect storage and try again.`);
        if (typeof adoptAccount !== 'string' || !adoptAccount || require('./project-edit-target.cjs').storageAccount(remote) !== adoptAccount) {
          throw new Error(`"${expectName}" was approved to be saved as "${adoptTo}" in a different storage account than the one connected now, so nothing was saved. Ask again to save it in this one.`);
        }
        if (!project.projectFolder) {
          const folder = await ensureProjectFolder(project);
          if (!folder) throw new Error(`Could not create this project's storage folder, so "${expectName}" was not edited. Nothing was saved. Check the storage connection and try again.`);
          // Recorded at once, as an upload does: the folder now exists in storage whatever happens next.
          project.projectFolder = folder;
          project.sourceFolders = [...new Set([...(project.sourceFolders || []), folder])];
          saveProjects(PROJECTS);
        }
        const destination = uploads.destinationFor(project, name, { connection: remote });
        if (destination !== adoptTo) throw new Error(`saving now would write "${destination}" instead of "${adoptTo}", the file that was approved; nothing was saved. Ask again to edit it there.`);
        let version;
        try { version = await storageClient.fileVersion(remote, adoptTo); }
        catch (err) { throw new Error(editRefusal(adoptTo, err)); }
        if (version.exists) throw new Error(`"${adoptTo}" already exists in storage and noevia has not read it, so it was not overwritten. Nothing was saved. Sync this project's Sources, then edit that file.`);
        ifNoneMatch = '*';
      } else if (edit) {
        const destination = remote && project.projectFolder ? uploads.destinationFor(project, name, { connection: remote }) : remote ? null : name;
        if (destination !== expectName) {
          throw new Error(remote
            ? `saving now would write "${destination || name}" instead of editing "${expectName}" in place; nothing was saved`
            : `"${expectName}" is kept in this project's storage, which is not connected right now, so it cannot be edited in place; nothing was saved. Reconnect storage and try again.`);
        }
        if (remote) ifMatch = await confirmStoredVersion(remote, expectName, current);
      } else if (remote && !project.projectFolder) project.projectFolder = await ensureProjectFolder(project);
      let file;
      try {
        // noevia#2799: a create is create-only, so a file of that name already in storage that no sync
        // has listed yet is refused, never overwritten.
        file = await uploads.ingest(currentWorkspace(), project, name, bytes, { connection: remote, storageImpl: storageClient, ...(adopt ? { ifNoneMatch } : edit && remote ? { ifMatch } : remote ? { ifNoneMatch: '*' } : {}) });
      } catch (err) {
        if (adopt && err && err.code === 'changed') throw new Error(`"${adoptTo}" appeared in storage while this edit was being saved, so it was not overwritten. Nothing was saved. Sync this project's Sources, then edit that file.`);
        if (!edit && remote && err && err.code === 'changed') throw new Error(`"${uploads.destinationFor(project, name, { connection: remote })}" already exists in this project's storage and noevia has not read it, so it was not overwritten. Nothing was saved. Sync this project's Sources, then try again.`);
        if (err && err.code === 'changed') throw new Error(changedInStorage(expectName));
        if (edit && err && err.code === 'unknown') throw new Error(`The connection to storage failed while saving "${adopt ? adoptTo : expectName}", so noevia cannot tell whether the edit landed. Outcome unknown: sync this project's Sources to check whether it was saved before trying again.`);
        throw err;
      }
      const stored = adopt ? adoptTo : expectName;
      if (edit && file.name !== stored) throw new Error(`the edit was stored as "${file.name}", not "${stored}"; the project list was not changed`);
      if (getProject(project.id) !== project) throw new Error('the project was removed while writing; the project list was not changed');
      if (remote) project.sourceFolders = [...new Set([...(project.sourceFolders || []), project.projectFolder])];
      // A moved file (#687) leaves its plain-named copy behind in neither the list nor the index. The
      // copy is the first entry of that name with no source, found by name: a folder save above hands
      // back new file objects (the project store's merge), so `current` may no longer be in the list
      // (noevia#2624; the Rust front's write drops it the same way).
      let copyLeft = adopt;
      project.files = [...(project.files || []).filter((f) => {
        if (!f || f.name === file.name) return false;
        if (copyLeft && !f.source && f.name === expectName) { copyLeft = false; return false; }
        return true;
      }), file];
      project.updatedAt = Date.now();
      indexSource(project, file);
      saveProjects(PROJECTS);
      // #1914: the plain copy's index entries go once the list without it is on disk.
      if (adopt) {
        const userId = currentWorkspace().userId;
        // #1919: only if no source of that name is listed again by then (a re-upload's entries stay).
        afterSaved(() => { if (!(getProject(project.id)?.files || []).some((f) => f && f.name === expectName)) rag.deleteProjectFile(project.id, expectName, userId); }, 'index cleanup');
      }
      return file;
    });
  }
  function indexSource(project, file) {
    const workspace = currentWorkspace();
    workspace.assertActive?.();
    // #1726: with multimodal RAG on, the project's images (this source's, if it is one, or its figures)
    // are reconciled by the rate-limited media pass; off, this is a no-op.
    require('./multimodal-rag.cjs').sourceChanged(workspace.userId, project.id);
    if (require('./instruction-skills.cjs').inspect(file, project) || !file.content || require('./source-readability.cjs').isUnreadable(file)) {
      if (file.document) file.document.indexing = 'unavailable';
      // #1726: a source with no text (an image) keeps its image vector; only its text rows go.
      rag.deleteProjectFile(project.id, file.name, workspace.userId, { keepMedia: true });
      return;
    }
    if (file.document) file.document.indexing = 'pending';
    // #1917: the indexing outcome is recorded on the live view of the account: the one held, or,
    // when a failed store save dropped it meanwhile, the one read again from disk (same project
    // and file, by id and name).
    const mark = (state) => {
      let live;
      // #1919: an account removed meanwhile (410) ends this writer; it never recreates the account.
      try { live = typeof workspace.current === 'function' ? workspace.current() : workspace; } catch { return; }
      if (!live || live.revoked) return;
      const p = live === workspace ? (workspace.projects.includes(project) ? project : null) : (live.projects || []).find((x) => x && x.id === project.id);
      const f = !p ? null : live === workspace ? (project.files.includes(file) ? file : null) : (p.files || []).find((x) => x && x.name === file.name);
      if (!f || !f.document) return;
      f.document.indexing = state;
      try { const saved = live.saveProjects(); if (saved && typeof saved.catch === 'function') saved.catch(() => { /* logged by the workspace; the next pass retries */ }); }
      catch (err) { console.warn('[documents] could not save index state:', err.message); }
    };
    // #2191 round 2: the run's promise, so the index outbox (rust-index-outbox.cjs) acknowledges a job
    // only once its run settled. Every other caller ignores it, as before.
    return rag.indexProjectFile(project.id, file.name, file.content, workspace.userId).then(result => {
      if (workspace.revoked) return;
      mark(!result?.ok ? 'unavailable' : result.direct ? 'direct' : result.embedded < result.stored ? 'partial' : 'ready');
    }).catch((error) => {
      if (workspace.revoked) return;
      console.warn(`[documents] indexing ${project.id}/${file.name} failed:`, error?.stack || error);
      mark('failed');
    });
  }

  return {
    saveProjects, whenSaved, getProject, sanitizeChats, loadChats, saveChats, chatIdsElsewhere, saveFreeChats, setChatFlags, setChatTitle, setChatTitleAsync, chatAutoNamed,
    historyPath, readHistory,
    ensureProjectFolder, ensureProjectFolderDetailed, withSourceLock, pruneDocuments, writeProjectTextFile, indexSource,
  };
}

module.exports = { createProjectStore };
