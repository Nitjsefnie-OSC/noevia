// The phone's keyboard on Novie's computer. A phone opens it only for a text field, so there is one, unseen, in the picture. What the keyboard does to its text (also
// corrections, swiping and dictation) goes over as "so many back, then this text"; nothing stays in the field.
import { useEffect, useRef, type Ref } from 'react';
import { KEYS, typedInto } from '../data/novie-hand';
import { useT } from '../i18n';
import '../i18n/shell';

/** Something to delete: with an empty field a phone doesn't report "back". */
const FILL = '_'.repeat(24);

export function TypeHere({ ref, type, tap, onOpen }: { ref: Ref<HTMLTextAreaElement>; type: (text: string) => void; tap: (sym: number) => void; onOpen: (open: boolean) => void }) {
  const t = useT();
  const before = useRef(FILL);
  useEffect(() => () => onOpen(false), [onOpen]);
  const empty = (el: HTMLTextAreaElement) => { el.value = FILL; before.current = FILL; el.setSelectionRange(FILL.length, FILL.length); };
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
