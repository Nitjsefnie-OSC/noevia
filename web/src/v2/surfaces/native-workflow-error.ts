import { t } from '../i18n';
import '../i18n/agents';

/** The server's own sentence when it sent one, otherwise ours. */
export const message = (err: unknown) =>
  err instanceof Error && err.message && !(err instanceof TypeError) && !/^HTTP \d+$/.test(err.message)
    ? err.message
    : t('agents.workflows.error.generic');
