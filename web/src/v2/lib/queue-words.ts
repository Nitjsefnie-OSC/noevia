import type { Message } from '../../shared/types';
import { statusDetail } from '../../shared/chat-labels';
import type { QueueInfo } from '../data/inference-queue';
import { modelDisplayName } from '../../shared/model-display-name';
import { formatCount } from '../i18n/format';
import type { Translate } from '../i18n';
import '../i18n/chat';

// The words of a turn that waits for the model, in the interface language: "One chat is in line before yours. About 40 s." and "Switching model, about 38 s — #1 in line".
// A wait the router did not give is not guessed; a place it did not give is no line at all (the plain waiting line stays).

export function queueLine(t: Translate, q: QueueInfo): string {
  const position = formatCount(q.position);
  const known = q.etaS !== null && q.etaS >= 1;
  const seconds = formatCount(q.etaS ?? 0);
  if (q.state === 'swapping') return known ? t('chat.line.swapping', { position, seconds }) : t('chat.line.swappingNoEta', { position });
  const before = q.position - 1;
  const line = before < 1 ? t('chat.line.next') : before === 1 ? t('chat.line.beforeOne') : t('chat.line.beforeMany', { count: formatCount(before) });
  return known ? `${line} ${t('chat.line.about', { seconds })}` : line;
}

/** What a reply that has no text yet says: its place in line (the `queue` event), else the place the older `waitingForModel` status carries, else what the model's load is doing, else the server's own status line. */
export function replyWaitLine(t: Translate, m: Pick<Message, 'queue' | 'processingStatus' | 'processingStatusId' | 'processingStatusDetail'>): string {
  if (m.queue) return queueLine(t, m.queue);
  const detail = statusDetail(m.processingStatusDetail);
  if (m.processingStatusId === 'waitingForModel' && detail?.position !== undefined) {
    const line = queueLine(t, { state: 'queued', position: detail.position, etaS: null });
    return detail.waitedSeconds ? `${line} ${t('chat.line.waited', { seconds: formatCount(detail.waitedSeconds) })}` : line;
  }
  // A model that was not in memory: the wait is the load, said as that. The server only sends seconds it has measured on earlier loads.
  if (m.processingStatusId === 'loadingModel' && detail?.model) {
    const model = modelDisplayName(detail.model);
    return detail.expectedSeconds ? t('chat.load.modelEta', { model, seconds: formatCount(detail.expectedSeconds) }) : t('chat.load.model', { model });
  }
  if (m.processingStatusId === 'modelReady') return t('chat.load.ready');
  if (m.processingStatusId === 'waitingEngine') return t('chat.load.engineBusy');
  return m.processingStatus || '';
}
