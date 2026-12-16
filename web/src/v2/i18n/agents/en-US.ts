// AGENTS strings in American English: only the words that are spelled differently. Everything else comes from en-GB.
import type { AgentsKey } from './en-GB';
export const EN_US_AGENTS: Partial<Record<AgentsKey, string>> = {
  "agents.state.cancelled": "Canceled",
  "agents.ctl.stopped.one": "Stopped. 1 run canceled and agents paused.",
  "agents.ctl.stopped.other": "Stopped. {count} runs canceled and agents paused.",
  "agents.ctl.stopBody": "Every running agent run of yours is canceled now and agents stay paused until you resume them.",
  "agents.ctl.pauseBody": "No new agent runs start until you resume. Runs already going are not canceled.",
  "agents.flows.starter.summarize.name": "Summarize a web page",
  "agents.flows.starter.summarize.summary": "Summarize",
  "agents.flows.starter.summarize.system": "Summarize web pages in at most five short bullet points. Use only the text provided.",
  "agents.flows.starter.summarize.prompt": "Summarize this page:",
};
