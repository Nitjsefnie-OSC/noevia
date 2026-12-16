// The ready-made workflows a person can add and then change: the four that used to be n8n starters.
// Their words are in the person's language, so the model answers in it too.
import { t } from '../i18n';
import '../i18n/agents';

export interface FlowStarter {
  id: 'health' | 'ask' | 'morning' | 'summarize';
  definition: { name: string; description: string; inputs: { name: string; label: string; default: string }[]; steps: Record<string, unknown>[] };
}

export function flowStarters(): FlowStarter[] {
  return [
    {
      id: 'health',
      definition: {
        name: t('agents.flows.starter.health.name'),
        description: t('agents.flows.starter.health.description'),
        inputs: [],
        steps: [{ id: 'check', name: t('agents.flows.starter.health.check'), kind: 'system_check' }],
      },
    },
    {
      id: 'ask',
      definition: {
        name: t('agents.flows.starter.ask.name'),
        description: t('agents.flows.starter.ask.description'),
        inputs: [{ name: 'question', label: t('agents.flows.starter.ask.label'), default: t('agents.flows.starter.ask.question') }],
        steps: [{ id: 'ask', name: t('agents.flows.starter.ask.step'), kind: 'model', prompt: '{{input.question}}', maxTokens: 600 }],
      },
    },
    {
      id: 'morning',
      definition: {
        name: t('agents.flows.starter.morning.name'),
        description: t('agents.flows.starter.morning.description'),
        inputs: [],
        steps: [
          {
            id: 'write',
            name: t('agents.flows.starter.morning.write'),
            kind: 'model',
            system: t('agents.flows.starter.morning.system'),
            prompt: t('agents.flows.starter.morning.prompt', { date: '{{today}}' }),
            maxTokens: 600,
          },
          { id: 'note', name: t('agents.flows.starter.morning.note'), kind: 'notify', title: t('agents.flows.starter.morning.name'), body: '{{steps.write}}' },
        ],
      },
    },
    {
      id: 'summarize',
      definition: {
        name: t('agents.flows.starter.summarize.name'),
        description: t('agents.flows.starter.summarize.description'),
        inputs: [{ name: 'url', label: t('agents.flows.starter.summarize.label'), default: 'https://example.com/' }],
        steps: [
          { id: 'fetch', name: t('agents.flows.starter.summarize.fetch'), kind: 'http', method: 'GET', url: '{{input.url}}', retries: 1 },
          { id: 'text', name: t('agents.flows.starter.summarize.text'), kind: 'transform', op: 'page_text', input: '{{steps.fetch}}', maxChars: 6000 },
          {
            id: 'summary',
            name: t('agents.flows.starter.summarize.summary'),
            kind: 'model',
            system: t('agents.flows.starter.summarize.system'),
            prompt: `${t('agents.flows.starter.summarize.prompt')}\n\n{{steps.text}}`,
            maxTokens: 350,
          },
        ],
      },
    },
  ];
}
