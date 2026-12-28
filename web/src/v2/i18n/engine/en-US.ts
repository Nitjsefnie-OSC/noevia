// ENGINE strings in American English: only the words that are spelled differently. Everything else comes from en-GB.
import type { EngineKey } from './en-GB';
export const EN_US_ENGINE: Partial<Record<EngineKey, string>> = {
  "engine.job.cancelled": "Canceled",
  "engine.dl.cancelling": "Canceling…",
  "ai.providers.accent": "Color",
  "ai.providers.accentOption": "Color {n}",
  "ai.providers.savedAccent": "Color saved.",
  "ai.dl.cancelled": "Canceled",
  "ai.cli.sheet.cancelled": "Sign-in canceled.",
  "engine.ev.license": "License: {license}",
  "engine.home.what.music": "It recognizes and describes music and sounds.",
};
