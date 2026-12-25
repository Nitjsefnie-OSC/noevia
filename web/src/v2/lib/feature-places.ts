// Where each server switch (Settings used to list all 27 on one page, "Features") is shown: on the page it belongs to. Pure, no imports, so a test can
// hold it against the server's catalogue (contracts/features/catalog.json): no switch may be without a place.
//
// - `ready`: it works end to end. An ordinary row on that page.
// - not ready: shown only while it is ON, so whoever switched it on can switch it off; it comes back for good when it is finished
//   (who finishes what: the goal document).
// A switch the server's own set-up fixes has no switch here: nobody can change it. The ones about privacy and sign-in are still said while they are on (`fixedFor`).

export type FeaturePlace = 'Assistant' | 'Layout' | 'Engine' | 'Privacy' | 'Memory' | 'Providers' | 'Devices' | 'Agent' | 'Backups';
const PLACES: readonly string[] = ['Assistant', 'Layout', 'Engine', 'Privacy', 'Memory', 'Providers', 'Devices', 'Agent', 'Backups'] satisfies FeaturePlace[];
export const isFeaturePlace = (page: string): page is FeaturePlace => PLACES.includes(page);
/** The part of a page that holds its switches, so a search can go right to it. */
export const switchSection = (place: FeaturePlace) => `switches-${place.toLowerCase()}`;
export interface FeatureHome { place: FeaturePlace; ready: boolean }

export const FEATURE_HOMES: Readonly<Record<string, FeatureHome>> = {
  generativeUi: { place: 'Assistant', ready: true },
  steerQueue: { place: 'Assistant', ready: true },
  chatFraming: { place: 'Assistant', ready: false },
  framingReasoner: { place: 'Assistant', ready: false },
  previews: { place: 'Layout', ready: false },
  kiwix: { place: 'Assistant', ready: true },
  routingModes: { place: 'Engine', ready: true },
  engineView: { place: 'Engine', ready: true },
  systemOneRouting: { place: 'Engine', ready: false },
  toolGate: { place: 'Engine', ready: false },
  toolRouter: { place: 'Engine', ready: true },
  stepSupervision: { place: 'Engine', ready: false },
  provenancePolicy: { place: 'Privacy', ready: true },
  diaryMcpWrite: { place: 'Privacy', ready: true },
  brainContext: { place: 'Memory', ready: false },
  chatgptOAuth: { place: 'Providers', ready: true },
  nativeClientAuth: { place: 'Devices', ready: true },
  agentMissions: { place: 'Agent', ready: true },
  deepResearch: { place: 'Agent', ready: true },
  browserExecutor: { place: 'Agent', ready: false },
  offsiteBackup: { place: 'Backups', ready: true },
  // Everything about coding tasks stands together in Settings: the Code page holds nothing that is for everyone on this server.
  codeHarness: { place: 'Agent', ready: true },
  plannerReview: { place: 'Agent', ready: false },
  constrainedPlanDecoding: { place: 'Agent', ready: false },
  codePipeline: { place: 'Agent', ready: false },
  codeMerge: { place: 'Agent', ready: false },
  executorGuard: { place: 'Agent', ready: false },
};

/** A switch a newer server knows and this page does not: it is never lost, it goes to Models. */
const UNKNOWN: FeatureHome = { place: 'Engine', ready: true };
export const featureHome = (name: string): FeatureHome => (Object.hasOwn(FEATURE_HOMES, name) ? FEATURE_HOMES[name] : UNKNOWN);

export interface SwitchState { name: string; enabled: boolean; locked?: boolean; unavailable?: string | null }

/** The switches of one page. `kept` are the names already on screen: a switch just turned off stays until the page is left, so it can be turned on again. */
export function switchesFor<T extends SwitchState>(place: FeaturePlace, all: readonly T[], kept: ReadonlySet<string> = new Set()): T[] {
  return all.filter((f) => {
    const home = featureHome(f.name);
    if (home.place !== place || f.locked) return false;
    if (f.enabled || kept.has(f.name)) return true;
    return home.ready && !f.unavailable;
  });
}

/** What concerns a person's data or sign-in is said even when nobody can change it here. */
const SAID_WHEN_FIXED: readonly string[] = ['diaryMcpWrite', 'chatgptOAuth', 'nativeClientAuth', 'routingModes', 'provenancePolicy', 'offsiteBackup'];
/** The switches of one page that the server's set-up holds on, for a line of text without a switch. */
export function fixedFor<T extends SwitchState>(place: FeaturePlace, all: readonly T[]): T[] {
  return all.filter((f) => f.locked && f.enabled && SAID_WHEN_FIXED.includes(f.name) && featureHome(f.name).place === place);
}
