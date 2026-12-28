// A16 Settings search: find a page by what you want to do ("backup", "export", "forget", "password"), not only by its title. Pure, no React.
// Same rule as classic's SettingsShell search: a page matches when its name or one of its task words holds the typed text (case ignored), and a page
// that matched only by a task word says which word, so a person sees why it is in the list.

/** Every Settings page, in the order the dialog lists them, and the ones only an administrator is offered (the panes also render nothing for anyone else). */
export const SETTINGS_PAGE_LIST = ['Appearance', 'Layout', 'Mods', 'Account', 'Devices', 'Assistant', 'Memory', 'Integrations', 'Privacy', 'Constitution', 'Your data', 'Providers', 'Engine', 'Environments', 'Members', 'Backups', 'Web address', 'Service tokens', 'General', 'Keybindings', 'About', 'Archive', 'Agent'] as const;
/** Pages there are only while the server offers them to this person; everything below leaves them out unless it is told that they are offered. */
export const SETTINGS_OFFERED_PAGES = ['Mail'] as const;
/** Wide screens: the six groups of the sidebar, in order, and the pages under each. The first three are the person's own, the rest are the workspace's. Every page is
 *  in exactly one group (a page the person is not offered is left out, and a group with none is not drawn). */
export const SETTINGS_GROUPS: readonly { id: SettingsGroupId; pages: readonly SettingsPageName[] }[] = [
  { id: 'accounts-ai', pages: ['Providers', 'Engine', 'Mail', 'Account'] },
  { id: 'chat-assistant', pages: ['General', 'Assistant', 'Memory', 'Keybindings'] },
  { id: 'appearance', pages: ['Appearance', 'Layout', 'Mods'] },
  { id: 'agents-automation', pages: ['Agent', 'Environments', 'Integrations'] },
  { id: 'privacy-data', pages: ['Privacy', 'Constitution', 'Your data', 'Archive', 'Backups'] },
  { id: 'system', pages: ['Devices', 'Web address', 'Members', 'Service tokens', 'About'] },
];
export const PERSONAL_GROUPS: readonly SettingsGroupId[] = ['accounts-ai', 'chat-assistant', 'appearance'];
export const SETTINGS_ADMIN_ONLY = ['Members', 'Service tokens', 'Backups', 'Web address', 'Agent'] as const;

/** The five groups of Appearance and the words each is looked for by, so a search opens the right one. */
export const APPEARANCE_GROUPS = ['themes', 'colors', 'fonts', 'shape', 'transparency'] as const;
export type AppearanceGroup = (typeof APPEARANCE_GROUPS)[number];
export const APPEARANCE_WORDS: Record<AppearanceGroup, string> = {
  themes: 'themes dark light mode system look burgundy cobalt terracotta pine slate violet espresso rose graphite matcha',
  colors: 'colours colors palette accent background surface true black oled',
  fonts: 'fonts typeface typography text serif sans classic inter fraunces jetbrains onest suse kodchasan',
  shape: 'shape corners corner radius rounded round sharp soft',
  transparency: 'transparency transparent glass frosted blur opacity glow ambient light',
};
/** Which group the typed text is about, in English or in the words of the interface language; null when it is about the page as a whole. */
export function appearanceGroupFor(query: string, local: Partial<Record<AppearanceGroup, string>> = {}): AppearanceGroup | null {
  const q = query.trim().toLowerCase();
  if (!q) return null;
  const words = (g: AppearanceGroup) => `${APPEARANCE_WORDS[g]} ${local[g] ?? ''}`.toLowerCase().split(/\s+/).filter(Boolean);
  return APPEARANCE_GROUPS.find((g) => words(g).includes(q)) ?? APPEARANCE_GROUPS.find((g) => words(g).some((w) => w.startsWith(q))) ?? APPEARANCE_GROUPS.find((g) => words(g).some((w) => w.includes(q))) ?? null;
}
/** `keywords` with the task words of the interface language added to some pages. */
export function withLocalWords(keywords: Record<string, string>, local: Partial<Record<string, string>>): Record<string, string> {
  return { ...keywords, ...Object.fromEntries(Object.entries(local).map(([page, words]) => [page, `${keywords[page] ?? ''} ${words ?? ''}`])) };
}

export const SETTINGS_KEYWORDS: Record<string, string> = {
  Appearance: Object.values(APPEARANCE_WORDS).join(' '),
  Layout: 'sidebar rail order sections hide show density compact inspector home suggestions workspace screen phone desktop tablet',
  Mods: 'mods mod theme tokens json import custom colour color radius font override',
  Account: 'account profile name display password passkey fingerprint sign out sessions login security devices notifications enter send key diary',
  Devices: 'app password passwords obsidian webdav sync connect device native apps phone files hermes',
  // The page's id stays "Assistant" (its address, `#/settings/assistant`); its visible name is "Response style" (#187), so "assistant" stays a task word.
  Assistant: 'response style assistant answer style tone length custom instructions emoji headings lists language reply personalisation personalization',
  Memory: 'remember forget facts clear delete project memory lines',
  Integrations: 'google drive nextcloud storage webdav s3 chatgpt openai provider providers api key connectors connect tools permissions cloud',
  Privacy: 'cloud local routing sensitive tags organising organizing mirror diary thinking reasoning',
  Constitution: 'constitution core rules principles governance policy tier hash sha256 rollback version history readonly read-only additive instructions',
  'Your data': 'export import download retention delete archived chats conversations history keep',
  General: 'chat send enter key newline shift accessibility screen reader motion reduce animation animations movement language locale region notifications notify alerts sound time format date',
  Keybindings: 'keyboard shortcuts keys hotkeys bindings enter escape slash search',
  About: 'version build licence license licenses open source notices credits mit third party attribution',
  Agent: 'agent always online mind loop status wake tick queue memory memories tools methods actions recent hermes autonomous background',
  Archive: 'archived chats restore unarchive threads old',
  Providers: 'provider providers account accounts sign in login sign out subscription claude gemini google chatgpt codex local engine binary runtime status api key agent providers ai coding agents permissions what agents may do always ask never approve commands',
  Environments: 'environment environments machine machines map list link online offline standby host server inference ssh workspaces automation hermes n8n',
  Engine: 'model models roles automatic auto fast smart code creative vision thinking effort sampling mtp memory budget idle unload speed gpu download ai',
  Members: 'users people invite invitation recovery link add remove accounts disable',
  'Service tokens': 'service token tokens api key bearer n8n hermes gateway inference owner scope revoke mint',
  Mail: 'mail gmail google inbox email',
  Backups: 'backup backups restore recovery key google drive copy offsite off-site',
  'Web address': 'domain url https public address passkeys origin',
};

/** What an administrator's search also finds: the names of the server's switches on the page each is on (`words`), and the old page that listed them all. */
export function adminKeywords(words: (page: string) => readonly string[]): Record<string, string> {
  return Object.fromEntries(Object.entries(SETTINGS_KEYWORDS).map(([page, own]) =>
    [page, [own, ...(page === SETTINGS_MOVED.features ? ['features switches experimental'] : []), ...new Set(words(page))].join(' ')]));
}

export type SettingsPageName = (typeof SETTINGS_PAGE_LIST)[number] | (typeof SETTINGS_OFFERED_PAGES)[number];

/** What seven pages were called before Dec 22, 2026, in every language where the name changed (the English one is the page's id), so a person who knows the old name still finds the page. */
export const SETTINGS_OLD_NAMES: Partial<Record<string, readonly string[]>> = {
  Appearance: ['Darstellung', 'Apariencia', 'Apparence', 'Aspetto', 'Utseende', 'Weergave', 'Aparência'],
  Integrations: ['Integrationen', 'Integraciones', 'Intégrations', 'Integrazioni', 'Integrasjoner', 'Integraties', 'Integrações', 'Integrationer'],
  Constitution: ['Verfassung', 'Constitución', 'Costituzione', 'Grunnlov', 'Grondwet', 'Constituição', 'Konstitution'],
  Environments: ['Umgebungen', 'Entornos', 'Environnements', 'Ambienti', 'Miljøer', 'Omgevingen', 'Ambientes', 'Miljöer'],
  'Service tokens': ['Dienst-Tokens', 'Tokens de servicio', 'Jetons de service', 'Token di servizio', 'Tjenestetokener', 'Servicetokens', 'Tokens de serviço', 'Tjänstetokens'],
  Archive: ['Archiv', 'Archivo', 'Archives', 'Archivio', 'Arkiv', 'Archief', 'Arquivo'],
};

/** The old name or task word of a page that holds the typed text (lower case), or null. Text that spans several task words is given back as typed. */
function otherWord(page: string, q: string, keywords: Record<string, string> = SETTINGS_KEYWORDS): string | null {
  const words = (keywords[page] ?? '').toLowerCase();
  const old = SETTINGS_OLD_NAMES[page] ?? [];
  return old.find((n) => n.toLowerCase() === q)
    ?? (words.includes(q) ? words.split(/\s+/).find((w) => w.includes(q)) ?? q : old.find((n) => n.toLowerCase().includes(q)) ?? null);
}

export type SettingsGroupId =
  | 'accounts-ai'
  | 'chat-assistant'
  | 'agents-automation'
  | 'appearance'
  | 'privacy-data'
  | 'system';

export interface SettingsSectionDef {
  /** Stable page id from SETTINGS_PAGE_LIST (used for labels, keywords, and legacy hash matching). */
  page: SettingsPageName;
  /** Section anchor slug (matches legacy `#/settings/<slug>`). */
  slug: string;
  /** True when only administrators may view this section. */
  adminOnly?: boolean;
  /** True when the server decides whether this person has it (SETTINGS_OFFERED_PAGES). */
  offeredOnly?: boolean;
}

export interface SettingsConsolidatedGroup {
  id: SettingsGroupId;
  /** Non-admin-only group-level search keywords (admin-only terms stay on their section's SETTINGS_KEYWORDS). */
  keywords: string;
  sections: readonly SettingsSectionDef[];
}

const ADMIN_SET = new Set<string>(SETTINGS_ADMIN_ONLY);
const OFFERED_SET = new Set<string>(SETTINGS_OFFERED_PAGES);
const sec = (page: SettingsPageName): SettingsSectionDef => ({
  page,
  slug: page.toLowerCase().replace(/ /g, '-'),
  ...(ADMIN_SET.has(page) ? { adminOnly: true } : {}),
  ...(OFFERED_SET.has(page) ? { offeredOnly: true } : {}),
});

/** Consolidated 6-group Settings map. Accounts & AI is first and the desktop default; Account is last inside Accounts & AI. */
export const SETTINGS_CONSOLIDATED_GROUPS: readonly SettingsConsolidatedGroup[] = [
  {
    id: 'accounts-ai',
    keywords: 'accounts ai sign in login claude gemini chatgpt codex subscription providers local engine models api providers connectors storage agent providers account coding agents permissions always ask never',
    // Mail first: "google" is about it more than about the page that also has Gemini's sign-in.
    sections: [sec('Mail'), sec('Providers'), sec('Engine'), sec('Integrations'), sec('Service tokens'), sec('Account')],
  },
  {
    id: 'chat-assistant',
    keywords: 'chat assistant response style memory keybindings shortcuts general language notifications',
    sections: [sec('General'), sec('Assistant'), sec('Memory'), sec('Keybindings')],
  },
  {
    id: 'appearance',
    keywords: 'appearance theme dark light layout sidebar rail mods colors fonts shape transparency',
    sections: [sec('Appearance'), sec('Layout'), sec('Mods')],
  },
  {
    id: 'agents-automation',
    keywords: 'agents automation environments machines hermes n8n workspaces',
    sections: [sec('Agent'), sec('Environments')],
  },
  {
    id: 'privacy-data',
    keywords: 'privacy constitution rules governance data export import archive cloud local routing diary',
    sections: [sec('Privacy'), sec('Constitution'), sec('Your data'), sec('Archive'), sec('Backups')],
  },
  {
    id: 'system',
    keywords: 'system devices about version licenses',
    sections: [sec('Devices'), sec('Members'), sec('Web address'), sec('About')],
  },
];

export const DEFAULT_SETTINGS_GROUP: SettingsGroupId = 'accounts-ai';

export interface SettingsLegacyRedirect {
  group: SettingsGroupId;
  section: string;
  page: SettingsPageName;
  adminOnly: boolean;
}

/** Every legacy `#/settings/<old-slug>` hash mapped to its consolidated group and section anchor. */
export const SETTINGS_LEGACY_REDIRECTS: Readonly<Record<string, SettingsLegacyRedirect>> = Object.freeze(
  Object.fromEntries([
    ...SETTINGS_CONSOLIDATED_GROUPS.flatMap((g) =>
      g.sections.map((s) => [s.slug, { group: g.id, section: s.slug, page: s.page, adminOnly: Boolean(s.adminOnly) }] as const),
    ),
    ['chat', { group: 'chat-assistant' as SettingsGroupId, section: 'general', page: 'General' as SettingsPageName, adminOnly: false }],
    ['features', { group: 'chat-assistant' as SettingsGroupId, section: 'assistant', page: 'Assistant' as SettingsPageName, adminOnly: false }],
    ['advanced', { group: 'appearance' as SettingsGroupId, section: 'layout', page: 'Layout' as SettingsPageName, adminOnly: false }],
    ['tokens', { group: 'accounts-ai' as SettingsGroupId, section: 'service-tokens', page: 'Service tokens' as SettingsPageName, adminOnly: true }],
    ['api-providers', { group: 'accounts-ai' as SettingsGroupId, section: 'api-providers', page: 'Providers' as SettingsPageName, adminOnly: false }],
    ['agent-providers', { group: 'accounts-ai' as SettingsGroupId, section: 'agent-providers', page: 'Providers' as SettingsPageName, adminOnly: false }],
  ]),
);

const GROUP_IDS = new Set<string>(SETTINGS_CONSOLIDATED_GROUPS.map((g) => g.id));

export interface ResolvedSettingsRoute {
  groupId: SettingsGroupId | null;
  /** Section anchor to expand/scroll to, or null (always null for non-admins hitting an admin-only legacy slug). */
  sectionId: string | null;
  /** True when the incoming slug was a legacy category slug that should rewrite to `#/settings/<groupId>`. */
  redirected: boolean;
}

function sectionForGroup(groupId: SettingsGroupId, rawSection: string, isAdmin: boolean): string | null {
  const secSlug = rawSection.trim().toLowerCase();
  if (!secSlug) return null;
  const entry = SETTINGS_LEGACY_REDIRECTS[secSlug];
  if (entry && entry.group === groupId) {
    return entry.adminOnly && !isAdmin ? null : entry.section;
  }
  if (groupId === 'agents-automation' && secSlug === 'workspaces') return 'workspaces';
  return null;
}

/** Resolve a `#/settings/<slug>` or `#/settings/<group>#<section>` sub-route into a consolidated group + optional section anchor. */
export function resolveSettingsRoute(slug: string, isAdmin: boolean, fragment = ''): ResolvedSettingsRoute {
  const trimmed = slug.trim();
  const hashIdx = trimmed.indexOf('#');
  const raw = (hashIdx >= 0 ? trimmed.slice(0, hashIdx) : trimmed).trim().toLowerCase();
  const inlineFrag = hashIdx >= 0 ? trimmed.slice(hashIdx + 1).trim().toLowerCase() : '';
  const frag = (fragment || inlineFrag).trim().toLowerCase();

  if (!raw) return { groupId: null, sectionId: null, redirected: false };
  if (GROUP_IDS.has(raw)) {
    const groupId = raw as SettingsGroupId;
    const explicit = frag ? sectionForGroup(groupId, frag, isAdmin) : null;
    // A phone writes the group and the page (`system#features`): when that page has moved to another group, the address follows it there.
    const moved = !explicit && Object.hasOwn(SETTINGS_MOVED, frag) ? SETTINGS_LEGACY_REDIRECTS[frag] : undefined;
    if (moved && moved.group !== groupId) return { groupId: moved.group, sectionId: moved.section, redirected: true };
    return {
      groupId,
      // A bare group names no section: it must not overwrite a jump that is already on its way (search, or a link from a pane).
      sectionId: explicit,
      redirected: false,
    };
  }
  const legacy = SETTINGS_LEGACY_REDIRECTS[raw];
  if (legacy) {
    return {
      groupId: legacy.group,
      sectionId: legacy.adminOnly && !isAdmin ? null : legacy.section,
      redirected: true,
    };
  }
  return { groupId: null, sectionId: null, redirected: false };
}

/** Desktop and tablet list one entry per page, under the SETTINGS_GROUPS headings. This one opens when the address names none. */
export const DEFAULT_SETTINGS_PAGE: SettingsPageName = 'Providers';

const ENGINE_PART = /^(all|add|free|models|live|get|downloads|roles|connections|machines|add-service|who|autotune|memory|usage|ai|ai-models|ai-who)$/;
/** Pages that are gone (Dec 22, 2026): their content moved, and a saved address opens the page it moved to. */
export const SETTINGS_MOVED: Readonly<Record<string, SettingsPageName>> = { chat: 'General', features: 'Assistant', advanced: 'Layout' };
const PAGE_BY_SLUG = new Map<string, SettingsPageName>([...[...SETTINGS_PAGE_LIST, ...SETTINGS_OFFERED_PAGES].map((p) => [sec(p).slug, p] as const), ...Object.entries(SETTINGS_MOVED)]);

/** Where an old group address lands on a wide screen: the first of these pages the person may open. */
const GROUP_LANDING: Record<SettingsGroupId, readonly SettingsPageName[]> = {
  'accounts-ai': ['Providers'],
  'chat-assistant': ['General'],
  'agents-automation': ['Agent', 'Environments'],
  appearance: ['Appearance'],
  'privacy-data': ['Privacy'],
  system: ['Devices'],
};

/** Addresses that name a section inside a page rather than a page. */
const PAGE_SECTIONS: Record<string, SettingsPageName> = { 'api-providers': 'Providers', 'agent-providers': 'Providers', workspaces: 'Environments' };

export interface ResolvedSettingsPage {
  page: SettingsPageName;
  /** Section inside the page to scroll to, or null. */
  sectionId: string | null;
  /** The address to rewrite to, or null when the address already names this page (or names nothing). */
  canonical: string | null;
}

/** Resolve a `#/settings/<page>` or older `#/settings/<group>#<section>` sub-route into one page of the sidebar. */
export function resolveSettingsPage(slug: string, isAdmin: boolean, fragment = ''): ResolvedSettingsPage {
  const [head = '', inline = ''] = slug.trim().toLowerCase().split('#');
  const raw = head.trim();
  const frag = (fragment || inline).trim().toLowerCase();
  // The Models page also takes a part of itself as the fragment (`#get`, `#live`, `#ai-who`), and it stays in the address.
  if (raw === 'engine' && ENGINE_PART.test(frag)) return { page: 'Engine', sectionId: null, canonical: null };
  const allowed = (p: SettingsPageName) => isAdmin || !ADMIN_SET.has(p);
  const find = (s: string): { page: SettingsPageName; sectionId: string | null } | null => {
    const inside = PAGE_SECTIONS[s];
    if (inside) return { page: inside, sectionId: s };
    const page = PAGE_BY_SLUG.get(s === 'tokens' ? 'service-tokens' : s);
    return page && allowed(page) ? { page, sectionId: null } : null;
  };
  const current = frag ? `${raw}#${frag}` : raw;
  const to = (page: SettingsPageName, sectionId: string | null): ResolvedSettingsPage => {
    const target = sectionId ? `${sec(page).slug}#${sectionId}` : sec(page).slug;
    return { page, sectionId, canonical: !raw || target === current ? null : `#/settings/${target}` };
  };
  const landing = (group: SettingsGroupId) => GROUP_LANDING[group].find(allowed) ?? DEFAULT_SETTINGS_PAGE;

  if (!raw) return to(DEFAULT_SETTINGS_PAGE, null);
  const named = frag && GROUP_IDS.has(raw) ? find(frag) : null;
  if (named) return to(named.page, named.sectionId);
  const hit = find(raw);
  if (hit) {
    const inner = frag ? find(frag) : null;
    return to(hit.page, inner && inner.page === hit.page ? inner.sectionId : hit.sectionId);
  }
  if (GROUP_IDS.has(raw)) return to(landing(raw as SettingsGroupId), null);
  // A page this person may not open lands where its group does; anything unknown opens the default page.
  const legacy = SETTINGS_LEGACY_REDIRECTS[raw];
  if (!legacy) return { page: DEFAULT_SETTINGS_PAGE, sectionId: null, canonical: '#/settings' };
  // The address names where they landed, so a reload stays there.
  const page = landing(legacy.group);
  return { page, sectionId: null, canonical: `#/settings/${sec(page).slug}` };
}

export interface SettingsPageMatch {
  page: SettingsPageName;
  /** True when the page's name holds the text (or nothing was typed). */
  byName: boolean;
  /** The word that put this page in the list when the name on screen does not hold the text: its English name, an old name or a task word. */
  via: string | null;
}

/** Sidebar search: the pages, in the order given, whose name (interface language or English), old name or task words hold the text. */
export function searchSettingsPages(pages: readonly SettingsPageName[], query: string, pageLabel: (page: SettingsPageName) => string, keywords: Record<string, string> = SETTINGS_KEYWORDS): SettingsPageMatch[] {
  const q = query.trim().toLowerCase();
  return pages.flatMap<SettingsPageMatch>((page) => {
    if (!q || pageLabel(page).toLowerCase().includes(q)) return [{ page, byName: true, via: null }];
    // The English name is not on screen here (another language, or a page that got a new name), so the result says it.
    if (page.toLowerCase().includes(q)) return [{ page, byName: true, via: page }];
    const via = otherWord(page, q, keywords);
    return via === null ? [] : [{ page, byName: false, via }];
  });
}

export interface ConsolidatedSearchMatch {
  groupId: SettingsGroupId;
  /** Specific matching section inside the group (to auto-expand/scroll), or null when matched at the group level. */
  sectionId: string | null;
  /** Human-readable hint showing why this group matched (e.g. a sub-section name or keyword), or null. */
  via: string | null;
}

/** Search across the 6 consolidated Settings groups and their role-visible sub-sections. */
export function searchConsolidatedSettings(
  isAdmin: boolean,
  query: string,
  groupLabel: (id: SettingsGroupId) => string,
  pageLabel: (page: SettingsPageName) => string,
  keywords: Record<string, string> = SETTINGS_KEYWORDS,
  /** The pages of SETTINGS_OFFERED_PAGES this person has. */
  offered: readonly SettingsPageName[] = [],
): ConsolidatedSearchMatch[] {
  const q = query.trim().toLowerCase();
  if (!q) {
    return SETTINGS_CONSOLIDATED_GROUPS.map((g) => ({ groupId: g.id, sectionId: null, via: null }));
  }
  const ranked: { score: number; match: ConsolidatedSearchMatch }[] = [];
  for (const g of SETTINGS_CONSOLIDATED_GROUPS) {
    const visibleSections = g.sections.filter((s) => (isAdmin || !s.adminOnly) && (!s.offeredOnly || offered.includes(s.page)));
    const title = groupLabel(g.id);
    const titleHit = title.toLowerCase().includes(q) || g.id.includes(q);

    // Rank direct section/group title matches (score 0) ahead of keyword-only matches (score 1).
    let nameHit: { slug: string; via: string } | null = null;
    for (const s of visibleSections) {
      const label = pageLabel(s.page);
      const shown = label.toLowerCase().includes(q);
      if (shown || s.page.toLowerCase().includes(q) || s.slug.includes(q)) {
        nameHit = { slug: s.slug, via: shown ? label : `${label} · ${s.page}` };
        break;
      }
    }
    if (nameHit) {
      ranked.push({
        score: 0,
        match: { groupId: g.id, sectionId: nameHit.slug, via: titleHit ? null : nameHit.via },
      });
      continue;
    }
    if (titleHit) {
      ranked.push({ score: 0, match: { groupId: g.id, sectionId: null, via: null } });
      continue;
    }

    let kwHit: { slug: string; via: string } | null = null;
    for (const s of visibleSections) {
      const word = otherWord(s.page, q, keywords);
      if (word !== null) {
        kwHit = { slug: s.slug, via: `${pageLabel(s.page)} · ${word}` };
        break;
      }
    }
    if (kwHit) {
      ranked.push({ score: 1, match: { groupId: g.id, sectionId: kwHit.slug, via: kwHit.via } });
      continue;
    }

    const gWords = g.keywords.toLowerCase();
    if (gWords.includes(q)) {
      const word = gWords.split(/\s+/).find((w) => w.includes(q)) ?? q;
      ranked.push({ score: 1, match: { groupId: g.id, sectionId: null, via: word } });
    }
  }
  return ranked.sort((a, b) => a.score - b.score).map((r) => r.match);
}

export interface SettingsMatch { id: string; /** The task word that put this page in the list when its name does not hold the text; null otherwise. */ via: string | null }

/** The pages that match `query`, in the order given. An empty query keeps every page. */
export function searchSettings(pages: readonly string[], query: string, keywords: Record<string, string> = SETTINGS_KEYWORDS): SettingsMatch[] {
  const q = query.trim().toLowerCase();
  if (!q) return pages.map((id) => ({ id, via: null }));
  return pages.flatMap<SettingsMatch>((id) => {
    if (id.toLowerCase().includes(q)) return [{ id, via: null }];
    const via = otherWord(id, q, keywords);
    return via === null ? [] : [{ id, via }];
  });
}
