// SETTINGS strings in American English: only the words that are spelled differently. Everything else comes from en-GB.
import type { SettingsKey } from './en-GB';
export const EN_US_SETTINGS: Partial<Record<SettingsKey, string>> = {
  "settings.theme.modSets": "Your change {name} sets the colors.",
  "settings.cat.appearanceSub": "Themes, colors & fonts",
  "settings.words.colors": "own colors",
  "settings.glass.own": "Off with your own colors",
  "settings.glass.ownNote": "With these colors words on glass would be hard to read, so it is solid.",
  "settings.theme.ownOff": "Your own colors are off.",
  "settings.ap.colors": "Colors",
  "settings.ap.colorsHint": "Change one and the colors are yours.",
  "settings.theme.modOff": "The colors of {name} are off.",
  "settings.mods.colorsOff": "A theme sets the colors now.",
  "settings.mods.colorsOn": "Use its colors",
  "settings.color.aria": "{label} color",
  "settings.reset.body": "This puts the theme, logo, custom colors, fonts, glow, corner radius and the modular layout (rail order, hidden sections, workspace modules, density and inspector) back to Noevia's stock defaults on this device. Your chats, projects and Diary are not touched.",
  "settings.privacy.organising": "Chat organizing",
  "settings.privacy.mirrorNeeds": "Needs the Diary and chat organizing.",
  "settings.mods.intro": "Declarative theme mods override color, corner radius and font tokens on this device. Every mod is validated against a strict token allowlist before it loads.",
  "settings.mods.importErrUnsafe": "Refused unsafe CSS syntax or URLs. Only hex colors and listed token names are allowed.",
  "settings.constitution.tier2LangPlaceholder": "For example: American English",
};
