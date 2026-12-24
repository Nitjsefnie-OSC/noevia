// The phone's keyboard on Novie's computer. A phone opens it only for a text field, so there is one, unseen, in the picture. What the keyboard does to its text (also
// corrections, swiping and dictation) goes over as "so many back, then this text"; nothing stays in the field.
import { useEffect, useRef, type RefObject } from 'react';
import { KEYS, typedInto } from '../data/novie-hand';
import { useT } from '../i18n';
import '../i18n/shell';

/** Something to delete: with an empty field a phone doesn't report "back". */
const FILL = '_'.repeat(24);

/** `blind`: no live picture, so what is typed is thrown away, here too: a later correction must not bring it back. */
export function TypeHere({ ref, blind, type, tap, onOpen }: { ref: RefObject<HTMLTextAreaElement | null>; blind: boolean; type: (text: string) => void; tap: (sym: number) => void; onOpen: (open: boolean) => void }) {
  const t = useT();
  const before = useRef(FILL);
  useEffect(() => () => onOpen(false), [onOpen]);
  // The cursor only while the field has the focus: moving it takes the focus along in some browsers.
  const empty = (el: HTMLTextAreaElement) => { el.value = FILL; before.current = FILL; if (document.activeElement === el) el.setSelectionRange(FILL.length, FILL.length); };
  useEffect(() => { if (ref.current) empty(ref.current); }, [blind, ref]);
  return (
    <textarea ref={ref} className="her-screen-keys" defaultValue={FILL} aria-label={t('shell.novieComputer.typeHere')} tabIndex={-1}
      autoCapitalize="off" autoCorrect="off" autoComplete="off" spellCheck={false} data-1p-ignore data-lpignore="true"
      onFocus={(e) => { empty(e.currentTarget); onOpen(true); }}
      onBlur={(e) => { empty(e.currentTarget); onOpen(false); }}
      onKeyDown={(e) => {
        const sym = KEYS[e.key];
        // Back and Return change the text and come as input; a phone names neither reliably here.
        if (sym === undefined || e.key === 'Backspace' || e.key === 'Enter' || e.nativeEvent.isComposing) return;
        e.preventDefault();
        tap(sym);
      }}
      onInput={(e) => {
        const el = e.currentTarget;
        if (blind) { empty(el); return; }
        const { back, text } = typedInto(before.current, el.value);
        before.current = el.value;
        for (let i = 0; i < back; i += 1) tap(KEYS.Backspace!);
        if (text) type(text);
        const composing = (e.nativeEvent as InputEvent).isComposing;
        if (!composing && (el.value.length < 8 || el.value.length > 200)) empty(el);
      }}
      onCompositionEnd={(e) => { if (e.currentTarget.value.length > 200) empty(e.currentTarget); }} />
  );
}
