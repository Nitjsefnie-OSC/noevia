import { useEffect, useState } from 'react';
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from '../components/ui/alert-dialog';
import { Button } from '../components/ui/button';
import { unsavedDiaryWords } from '../../shared/diary-unsent';
import '../i18n/auth';
import { useT } from '../i18n';

/** Before a sign-out by hand, while words of the Diary aren't saved: afterwards nothing of them is left on this device. Words that get saved meanwhile are no longer called unsaved. */
export function SignOutAsk({ userId, onAnswer }: { userId: string; onAnswer: (go: boolean) => void }) {
  const t = useT();
  const [words, setWords] = useState(() => unsavedDiaryWords(userId));
  const [did, setDid] = useState<'yes' | 'no' | null>(null);
  useEffect(() => { const timer = setInterval(() => setWords(unsavedDiaryWords(userId)), 500); return () => clearInterval(timer); }, [userId]);
  const copy = async () => { try { await navigator.clipboard.writeText(unsavedDiaryWords(userId).map((w) => w.words).join('\n\n')); setDid('yes'); } catch { setDid('no'); } };
  const none = words.length === 0;
  return (
    <AlertDialog open onOpenChange={(open) => { if (!open) onAnswer(false); }}>
      <AlertDialogContent data-sign-out-ask="">
        <AlertDialogHeader>
          <AlertDialogTitle>{t(none ? 'auth.unsaved.savedTitle' : 'auth.unsaved.title')}</AlertDialogTitle>
          <AlertDialogDescription>{t(none ? 'auth.unsaved.savedBody' : 'auth.unsaved.body')}</AlertDialogDescription>
        </AlertDialogHeader>
        {did && <p role="status" className="text-sm text-fg-muted">{t(did === 'yes' ? 'auth.unsaved.copied' : 'auth.unsaved.copyFailed')}</p>}
        <AlertDialogFooter>
          <AlertDialogCancel>{t('auth.unsaved.stay')}</AlertDialogCancel>
          {!none && <Button variant="outline" data-copy-unsaved="" onClick={() => void copy()}>{t('auth.unsaved.copy')}</Button>}
          <AlertDialogAction data-sign-out-anyway="" onClick={() => onAnswer(true)}>{t(none ? 'common.signOut' : 'auth.unsaved.anyway')}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
