import { useEffect, useState, type ReactNode } from 'react';
import '../../shared/i18n/assistants';
import { t as sharedT } from '../../shared/i18n';
import { listSpaces, type Space } from '../../shared/spaces-api';
import type { ToolCallView } from '../../shared/types';
import { ApprovalCard, ApproveButton, CallArguments, DenyButton, WholeText } from './ApprovalCard';
import { showDirectionControls } from '../../shared/visible-controls';

/** `rest`: the call holds something the card has no line for (another field, a value of another kind, no JSON at all). Then the call is shown as it is, too. */
function parsePageSaveArgs(args: string, target?: string): { spaceId: string; title: string; draft: string; rest: boolean } {
  try {
    const parsed = JSON.parse(args || '{}') as Record<string, unknown>;
    const draftIn = typeof parsed.content === 'string' ? 'content' : 'draft';
    return {
      rest: Object.entries(parsed).some(([k, v]) => !(['spaceId', 'title', draftIn].includes(k) && typeof v === 'string')),
      spaceId: typeof parsed.spaceId === 'string' && parsed.spaceId ? parsed.spaceId : (target || ''),
      title: typeof parsed.title === 'string' ? parsed.title : '',
      draft: typeof parsed.content === 'string' ? parsed.content : (typeof parsed.draft === 'string' ? parsed.draft : ''),
    };
  } catch {
    return { spaceId: target || '', title: '', draft: '', rest: !!args };
  }
}

/** #190: pending `space_page_save` approval card; resolves Space name and adds Space id when another Space shares the name. */
export function PageSaveCard({
  call,
  onDecide,
  provenanceNode,
}: {
  call: ToolCallView;
  onDecide?: (approvalId: string, d: 'approve' | 'deny' | 'approve_all') => void;
  provenanceNode?: ReactNode;
}) {
  const { spaceId, title, draft, rest } = parsePageSaveArgs(call.args, call.target);
  const [spacesState, setSpacesState] = useState<'loading' | 'failed' | Space[]>(spaceId ? 'loading' : []);
  useEffect(() => {
    if (!spaceId) { setSpacesState([]); return; }
    const controller = new AbortController();
    setSpacesState('loading');
    listSpaces(controller.signal)
      .then((res) => { if (!controller.signal.aborted) setSpacesState(res.spaces); })
      .catch(() => { if (!controller.signal.aborted) setSpacesState('failed'); });
    return () => controller.abort();
  }, [spaceId]);

  let destination = '';
  if (spaceId) {
    if (spacesState === 'loading') {
      destination = sharedT('pageSave.checking');
    } else if (spacesState === 'failed') {
      destination = sharedT('pageSave.unverified', { space: spaceId });
    } else {
      const match = spacesState.find((s) => s.id === spaceId);
      if (!match) {
        destination = sharedT('pageSave.unverified', { space: spaceId });
      } else if (spacesState.some((s) => s.id !== match.id && s.name === match.name)) {
        destination = sharedT('pageSave.askTwin', { space: match.name, id: match.id });
      } else {
        destination = sharedT('pageSave.ask', { space: match.name });
      }
    }
  }

  const id = call.approvalId;
  return (
    <ApprovalCard as="li" /* the Space it goes to is a part of the question: named later, it is asked anew */ asks={id && `${id} ${typeof spacesState === 'string' ? spacesState : 'known'}`} title={sharedT('pageSave.group')}
      actions={id && onDecide && <>
        <ApproveButton onClick={() => onDecide(id, 'approve')}>{sharedT('pageSave.approve')}</ApproveButton>
        <DenyButton onClick={() => onDecide(id, 'deny')}>{sharedT('pageSave.decline')}</DenyButton>
      </>}>
      {destination && <p className="text-fg-muted">{destination}</p>}
      {title && (
        <p>
          <span className="text-fg-muted">{sharedT('pageSave.titleLabel')}: </span>
          <span className="font-medium">{showDirectionControls(title)}</span>
        </p>
      )}
      {draft && (
        <div className="flex flex-col gap-1">
          <span className="text-xs text-fg-muted">{sharedT('pageSave.draftLabel')}</span>
          <WholeText text={draft} label={sharedT('pageSave.draftLabel')} />
        </div>
      )}
      {rest && <CallArguments args={call.args} />}
      {provenanceNode}
    </ApprovalCard>
  );
}

export function StoppedPageSaveNote({ call }: { call: ToolCallView }) {
  const spaceId = parsePageSaveArgs(call.args, call.target).spaceId;
  const spaceHref = spaceId ? `#/spaces/${encodeURIComponent(spaceId)}` : '#/spaces';
  return (
    <p role="status" className="flex flex-wrap items-center gap-2 border-t border-border px-2.5 py-2 text-xs text-warning">
      <span>{sharedT('pageSave.stoppedInFlight')}</span>
      <a href={spaceHref} className="font-medium underline hover:text-fg">{sharedT('pageSave.openSpace')}</a>
    </p>
  );
}
