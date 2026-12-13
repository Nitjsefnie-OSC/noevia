// A16 Settings search: find a page by what you want to do ("backup", "export", "forget", "password"), not only by its title. Pure, no React.
// Same rule as classic's SettingsShell search: a page matches when its name or one of its task words holds the typed text (case ignored), and a page
// that matched only by a task word says which word, so a person sees why it is in the list.

/** Every Settings page, in the order the dialog lists them, and the ones only an administrator is offered (the panes also render nothing for anyone else). */
export const SETTINGS_PAGE_LIST = ['Appearance', 'Layout', 'Mods', 'Account', 'Devices', 'Assistant', 'Memory', 'Integrations', 'Privacy', 'Your data', 'Providers', 'Engine', 'Environments', 'Members', 'Features', 'Backups', 'Web address', 'Advanced', 'Service tokens', 'General', 'Chat', 'Keybindings', 'About', 'Archive', 'Agent'] as const;
/** The left list is grouped: each heading and the pages under it (a page the person is not offered is left out, and a group with none is not drawn). */
export const SETTINGS_GROUPS: readonly { id: 'general' | 'agents' | 'connections' | 'admin' | 'more'; pages: readonly (typeof SETTINGS_PAGE_LIST)[number][] }[] = [
  { id: 'general', pages: ['General', 'Appearance', 'Layout', 'Mods', 'Chat', 'Keybindings', 'Account', 'Assistant', 'Memory', 'Privacy', 'Your data'] },
  { id: 'agents', pages: ['Providers', 'Engine', 'Agent', 'Integrations'] },
  { id: 'connections', pages: ['Environments', 'Devices', 'Web address'] },
  { id: 'admin', pages: ['Members', 'Service tokens', 'Features', 'Backups', 'Advanced'] },
  { id: 'more', pages: ['Archive', 'About'] },
];
export const SETTINGS_ADMIN_ONLY = ['Members', 'Service tokens', 'Features', 'Backups', 'Web address', 'Advanced', 'Agent'] as const;

export const SETTINGS_KEYWORDS: Record<string, string> = {
  Appearance: 'theme dark light mode colour color palette accent font text motion animation reduce screen layout phone desktop tablet',
  Layout: 'sidebar rail order sections hide show density compact inspector home suggestions workspace',
  Mods: 'mods mod theme tokens json import custom colour color radius font override',
  Account: 'profile name display password passkey fingerprint sign out sessions login security devices notifications enter send key diary',
  Devices: 'app password passwords obsidian webdav sync connect device native apps phone files',
  // The page's id stays "Assistant" (its address, `#/settings/assistant`); its visible name is "Response style" (#187), so "assistant" stays a task word.
  Assistant: 'response style assistant answer style tone length custom instructions emoji headings lists language reply personalisation personalization',
  Memory: 'remember forget facts clear delete project memory lines',
  Integrations: 'google drive nextcloud storage webdav s3 chatgpt openai provider providers api key connectors connect tools permissions cloud',
  Privacy: 'cloud local routing sensitive tags organising organizing mirror diary thinking reasoning',
  'Your data': 'export import download retention delete archived chats conversations history keep',
  General: 'language locale region notifications notify alerts sound sidebar order rail time format date',
  Chat: 'send enter key newline shift response style tone length accessibility screen reader motion reduce tool calls steps',
  Keybindings: 'keyboard shortcuts keys hotkeys bindings enter escape slash search',
  About: 'version build licence license licenses open source notices credits mit third party attribution',
  Agent: 'agent always online mind loop status wake tick queue memory memories tools methods actions recent hermes autonomous background',
  Archive: 'archived chats restore unarchive threads old',
  Providers: 'provider providers account sign in sign out subscription claude gemini google chatgpt codex local engine binary runtime status',
  Environments: 'environment environments machine machines map list link online offline standby host server inference ssh',
  Engine: 'model models roles automatic auto fast smart code creative vision thinking effort sampling mtp memory budget idle unload speed gpu download',
  Members: 'users people invite invitation recovery link add remove accounts disable',
  'Service tokens': 'service token tokens api key bearer n8n hermes gateway inference owner scope revoke mint',
  Features: 'switches experimental feature flags server deployment',
  Backups: 'backup backups restore recovery key google drive copy offsite off-site',
  'Web address': 'domain url https public address passkeys origin',
  Advanced: 'unfinished sample preview testing',
};

export interface SettingsMatch { id: string; /** The task word that put this page in the list when its name does not hold the text; null otherwise. */ via: string | null }

/** The pages that match `query`, in the order given. An empty query keeps every page. */
export function searchSettings(pages: readonly string[], query: string, keywords: Record<string, string> = SETTINGS_KEYWORDS): SettingsMatch[] {
  const q = query.trim().toLowerCase();
  if (!q) return pages.map((id) => ({ id, via: null }));
  return pages.flatMap<SettingsMatch>((id) => {
    if (id.toLowerCase().includes(q)) return [{ id, via: null }];
    const words = (keywords[id] ?? '').toLowerCase();
    if (!words.includes(q)) return [];
    // A single word that holds the text is shown as is; text that spans several words is shown as typed.
    return [{ id, via: words.split(/\s+/).find((w) => w.includes(q)) ?? q }];
  });
}
