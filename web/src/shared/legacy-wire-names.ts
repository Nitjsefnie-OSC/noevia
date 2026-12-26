// Names from the app's old brand that still have to be spoken on the wire or read back from a
// browser. The rest of the client uses Noevia names; these stay only until the server (or a
// browser that last saved under the old name) has moved over. They live in this one file so the
// guard test (tests/client/no-old-names.test.cjs) can allow them here and nowhere else.
//
// Server-side renames still to do are listed in the shared inventory
// (modelhost:~/noevia-work/agents/gate/rename-cowork/INVENTORY.md, "web needs server rename").

/** CSRF cookie the server sets today. The client reads CSRF_COOKIE first and falls back to this one. */
export const LEGACY_CSRF_COOKIE = 'cowork_csrf';
/** CSRF cookie name for HTTPS installs (host-locked). The client reads this first and falls back to LEGACY_CSRF_COOKIE. */
export const CSRF_COOKIE = '__Host-noevia_csrf';

/** Where this browser kept the phone/desktop layout choice before the rename. Read once, moved, then removed. */
export const LEGACY_LAYOUT_KEY = 'cowork-layout-mode';

/** Per-tab sessionStorage keys older builds wrote for one account; still cleared on an account change. */
export const LEGACY_TAB_ACCOUNT_KEYS: readonly string[] = ['cowork-nextcloud-flow', 'cowork-new-account'];

/** The server's value for the Code task mode on /api/chat, /api/toolboxes/permitted and saved chat records. */
export const WIRE_CODE_TASK_MODE = 'cowork' as const;
export type WireCodeTaskMode = typeof WIRE_CODE_TASK_MODE;

/** The sender label older builds saved on a reply that started a code task. Still drawn as "Task". */
export const LEGACY_CODE_TASK_SENDER = 'Cowork';

/** The Diary folder the server falls back to when none is saved (shown as the folder field's example). */
export const DEFAULT_DIARY_FOLDER = 'Cowork/Diary';

/** Request header the server reads for an explicit "Refresh from storage" press. */
export const STORAGE_RETRY_HEADER = 'X-Cowork-Storage-Retry';
