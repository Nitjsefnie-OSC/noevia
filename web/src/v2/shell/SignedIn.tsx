import { useEffect, useRef, useState, type ReactNode } from 'react';
import { AppShell } from './AppShell';
import { StartupMark } from './StartupMark';
import { useT } from '../i18n';
import { currentPreferences, loadPreferences, preferencesLoaded } from '../../shared/user-preferences';
import { WorkspaceProvider } from '../data/workspace';
import { ActiveTasksProvider } from '../data/active-tasks';
import { UnfinishedProvider } from '../lib/unfinished';
import { AgentsAvailabilityProvider } from '../data/agents-availability';
import { AiAvailabilityProvider } from '../data/ai-availability';
import { AreasProvider } from '../data/areas';

/** Holds the app back for a moment (the mark shows) until the interface language is known and its words are in memory: the account's saved choice
 *  comes with the first load of its preferences on a browser that has not kept it, and the chosen language's catalogue is its own small download.
 *  Without this the first screen would be English and then flip. A slow or failed fetch gives up after a moment and the app opens in English. */
function LanguageGate({ children }: { children: ReactNode }) {
  const t = useT();
  const [known, setKnown] = useState(() => currentPreferences().locale !== 'system' || preferencesLoaded());
  useEffect(() => {
    // They may have come between the first drawing and now.
    if (preferencesLoaded()) { setKnown(true); return; }
    let live = true;
    const done = () => { if (live) setKnown(true); };
    void loadPreferences().then(done, done);
    const timer = window.setTimeout(done, 2500);
    return () => { live = false; window.clearTimeout(timer); };
  }, []);
  // Only the first screen waits. A language changed later (Settings) keeps the app on screen with its state: words not yet arrived read as English for a moment.
  const opened = useRef(false);
  if (known && t.ready) opened.current = true;
  return opened.current ? <>{children}</> : <StartupMark />;
}

/** The signed-in app: the shared lists and switches the shell reads, then the shell. One module, so main.tsx fetches all of it in one chunk once the person is signed in
 *  (the sign-in page itself needs none of it). */
export function SignedInApp() {
  return (
    <LanguageGate>
      <UnfinishedProvider>
        <WorkspaceProvider>
          <ActiveTasksProvider>
            <AgentsAvailabilityProvider>
              <AiAvailabilityProvider>
                <AreasProvider>
                  <AppShell />
                </AreasProvider>
              </AiAvailabilityProvider>
            </AgentsAvailabilityProvider>
          </ActiveTasksProvider>
        </WorkspaceProvider>
      </UnfinishedProvider>
    </LanguageGate>
  );
}
