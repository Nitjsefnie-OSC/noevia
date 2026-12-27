'use strict';
// noevia#4670: whether a storage or file tool's call touches the Diary folder, or a folder that was it before. Such a call
// marks its chat before it runs (toolboxes.cjs), as a Diary tool does. The PLACE decides: the folder itself, anything in it,
// any folder above it, and whatever can't be judged. Rust's own runner asks the same (noevia-server `diary_place.rs`; both
// are held to core/contracts/diary-place.v1.vectors.json).

/** noevia's own file tools (rs/crates/storage-tools): their paths start at the connection's address. */
const OWN_TOOLS = new Set(['storage_list_folder', 'storage_read_file', 'storage_find_files', 'storage_write_file', 'storage_create_folder', 'storage_delete_file']);
/** The Nextcloud server's file tools: their paths start at the top of the person's files. */
const NEXTCLOUD_TOOL = /^nc_(?:webdav|share)_/;
const isStorageTool = (name) => OWN_TOOLS.has(name) || NEXTCLOUD_TOOL.test(String(name || ''));

/** What a call carries besides places: a file's text, a comment's. Never read as a path. */
const TEXT_KEYS = new Set(['content', 'message']);
const FILES_URL = /remote\.php\/(?:dav\/files\/[^/]+|webdav)(?:\/|$)/i;

/** A link that isn't one to the person's own files names a place nobody can tell. */
function strangeLink(text) {
  let s = text;
  for (let i = 0; i < 3; i++) { try { s = decodeURIComponent(s); } catch { break; } }
  return /:\/\/|\.php\//i.test(s) && !FILES_URL.test(s);
}

/** Whether the call can touch a Diary place. `storage` answers authService.getStorage's connection; one that can't be read
 *  is a place that can't be judged. False for every other tool, and for arguments the executor refuses unread. */
function touchesDiaryPlace(name, rawArgs, storage, opts) {
  if (!isStorageTool(name)) return false;
  let args;
  try { args = rawArgs ? JSON.parse(rawArgs) : {}; } catch { return false; }
  if (typeof args !== 'object' || args === null || Array.isArray(args)) return false;
  try {
    let at = storage();
    // No storage is connected: neither kind of tool has anything to read there.
    if (at?.kind === 'local') return false;
    if (at && OWN_TOOLS.has(name)) {
      const former = at.formerFolders;
      at = { ...at, baseUrl: '', ...(Array.isArray(former) ? { formerFolders: former.flatMap((f) => f.shut.map((folder) => ({ base: '', folder, shut: [] }))) } : {}) };
    }
    let strange = false;
    // Spaces around a name are dropped: some servers and our own path rule drop them, so the names can't be told apart.
    const plain = JSON.stringify(args, (key, value) => {
      if (typeof value !== 'string') return value;
      if (TEXT_KEYS.has(key)) return '';
      if (strangeLink(value)) strange = true;
      return value.split(/[/\\]/).map((part) => part.trim()).join('/');
    });
    if (strange) return true;
    // The outside providers' own guard (#452, #4540), asked as for a search: that also refuses a folder above, no folder
    // at all, a file named by its id, and everything where the Diary folder can't be worked out.
    return require('./provider-egress.cjs').toolRefusal({ provider: { external: true }, toolName: 'nc_webdav_find_by_name', rawArgs: plain, storage: at }, opts) !== null;
  } catch { return true; }
}

const UNMARKED_TEXT = 'ERROR: This tool was not run: it may reach your Diary folder, and this chat could not be marked as using the Diary. Nothing was read or changed.';

module.exports = { OWN_TOOLS, isStorageTool, touchesDiaryPlace, UNMARKED_TEXT };
