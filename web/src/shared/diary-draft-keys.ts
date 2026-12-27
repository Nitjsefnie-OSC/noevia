// Where this tab (sessionStorage) keeps Diary words that are not saved yet. Every key is `<prefix><account id>:<day or path>`. Sign-out clears every one of these
// and sign-in keeps only the account's own (account-device-state.ts), so a new kind of unsaved words belongs in this list and nowhere else.
export const DIARY_DRAFT_PREFIXES = {
  /** A day's page as typed (v2/lib/diary-model.ts). */
  page: 'noevia.v2.diary.draft:',
  /** A file of the Files section (v2/lib/diary-files-model.ts). */
  file: 'noevia.v2.diary.filedraft:',
  /** A new note not added to its day yet (v2/surfaces/DiaryEditor.tsx). */
  compose: 'noevia.v2.diary.compose:',
  /** A change to a note, half made, and the words set aside from one (v2/surfaces/DiaryEditor.tsx). */
  noteEdit: 'noevia.v2.diary.noteedit:',
  /** What stands in the box of a day's conversation (v2/data/diary-talk.ts). */
  talk: 'noevia.v2.diary.talk:',
  /** Messages of a day's conversation that the file doesn't have yet, as far as this tab knows (v2/data/diary-talk.ts). */
  outbox: 'noevia.v2.diary.outbox:',
} as const;
