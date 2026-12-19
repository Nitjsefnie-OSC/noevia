import { useId, useRef, useState } from 'react';
import { ArrowUp, Check, ChevronDown, FileText, Paperclip, Plus, Shield, ShieldCheck, X } from 'lucide-react';
import { NoeviaMark } from '../components/NoeviaMark';
import { Popover, PopoverContent, PopoverTrigger } from '../components/ui/popover';
import { useShell } from '../shell/shell-context';
import { useT } from '../i18n';
import { AgentsApiError, startTaskRun, uploadRunAttachment } from '../data/agents-api';
import { harnessReasonText, useHarnesses } from './AgentHarnesses';
import '../i18n/agents';
import '../i18n/common';
import './agent-draft.css';

type Effort = 'auto' | 'low' | 'high';
/** The two approval modes the server takes for a task (POST /api/agents/runs `approval`). */
export type TaskApproval = 'ask' | 'auto';

function initials(label: string) {
  const words = label.trim().split(/\s+/);
  return (words.length > 1 ? [words[0], words[words.length - 1]] : words)
    .map(word => Array.from(word)[0]).join('');
}

async function fileToBase64(file: File): Promise<string> {
  const buf = await file.arrayBuffer();
  const bytes = new Uint8Array(buf);
  let bin = '';
  for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]!);
  return btoa(bin);
}

/** Real free-text task composer wired to POST /api/agents/runs (kind: "task") and POST /api/agents/runs/{id}/attachments.
 *  No project is needed: a task starts with a prompt, a harness, an effort and an approval mode, nothing else.
 *  Approval is "ask" unless the server's agent settings allow full auto (`fullAuto`); then the person can pick "Approve for me", and the pick is what is sent. */
export function AgentDraft({ onStarted, fullAuto = false }: { onStarted?: (runId: string) => void; fullAuto?: boolean } = {}) {
  const t = useT();
  const shell = useShell();
  const input = useRef<HTMLInputElement>(null);
  const [draft, setDraft] = useState('');
  const [files, setFiles] = useState<File[]>([]);
  const [picked, setPicked] = useState<TaskApproval>('ask');
  // A pick only counts while full auto is allowed: if the setting turns off after the pick, the task asks first again.
  const approval: TaskApproval = fullAuto ? picked : 'ask';
  const [provider, setProvider] = useState<string | null>(null);
  const effortName = useId();
  const [effort, setEffort] = useState<Effort>('auto');
  const [panel, setPanel] = useState<'tools' | 'approval' | 'provider' | null>(null);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [startedRunId, setStartedRunId] = useState<string | null>(null);
  const [registry, retry] = useHarnesses(panel === 'provider');
  const choices = registry.kind === 'ready' ? registry.harnesses : [];
  // Task dispatch runs on Auto only (POST /api/agents/runs rejects any other harness with harness_unsupported).
  const taskHarnessOk = (id: string) => id === 'auto';
  const selected = choices.find(h => h.id === provider && taskHarnessOk(h.id) && h.available && (h.signedIn || h.localEndpoint));
  const providerName = selected?.label ?? t('agents.draft.auto');
  const efforts = { auto: t('agents.draft.auto'), low: t('agents.draft.low'), high: t('agents.draft.high') };

  const submit = async () => {
    const prompt = draft.trim();
    if (!prompt || sending) return;
    setPanel(null);
    setSending(true);
    setError(null);
    setStartedRunId(null);
    try {
      const { runId } = await startTaskRun({
        prompt,
        harness: 'auto',
        effort: effort === 'auto' ? 'medium' : effort,
        approval,
      });
      const failed: string[] = [];
      for (const file of files) {
        try {
          const dataBase64 = await fileToBase64(file);
          await uploadRunAttachment(runId, {
            name: file.name,
            contentType: file.type || 'application/octet-stream',
            dataBase64,
          });
        } catch {
          failed.push(file.name);
        }
      }
      setDraft('');
      setFiles([]);
      setStartedRunId(runId);
      if (failed.length) setError(t('agents.draft.attachFailed', { names: failed.join(', ') }));
      window.dispatchEvent(new Event('noevia:agents-changed'));
      onStarted?.(runId);
    } catch (e) {
      const msg = e instanceof AgentsApiError && e.message ? e.message : t('agents.draft.sendFailed');
      setError(msg);
    } finally {
      setSending(false);
    }
  };

  return (
    <>
      <form className="composer" data-agent-composer="" data-draft="" data-active={draft.trim() ? '' : undefined} onSubmit={e => { e.preventDefault(); void submit(); }}>
        <label className="sr-only" htmlFor="agent-home-draft">{t('agents.home.draftLabel')}</label>
        <textarea id="agent-home-draft" rows={2} autoComplete="off"
          value={draft} onChange={e => setDraft(e.target.value)}
          onKeyDown={e => { if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') { e.preventDefault(); void submit(); } }}
          placeholder={t('agents.draft.placeholder')} />
        <input type="file" multiple hidden ref={input} onChange={e => {
          const picked = Array.from(e.currentTarget.files ?? []);
          setFiles(prev => {
            const seen = new Set(prev.map(f => f.name));
            return [...prev, ...picked.filter(f => !seen.has(f.name))];
          });
          e.currentTarget.value = '';
        }} />
        {files.length > 0 && <div data-draft-files="">
          {files.map(file => <button key={file.name} type="button" aria-label={t('agents.draft.remove', { name: file.name })}
            onClick={() => setFiles(prev => prev.filter(f => f.name !== file.name))}>
            <FileText aria-hidden /><bdi>{file.name}</bdi><X aria-hidden />
          </button>)}
        </div>}
        <div data-agent-composer-row="" className="comp-row">
          <button type="button" className="icon-btn" data-draft-attach="" aria-label={t('agents.draft.attach')} title={t('agents.draft.attach')}
            onClick={() => input.current?.click()}><Paperclip className="i" aria-hidden /></button>
          <Popover open={panel === 'tools'} onOpenChange={open => setPanel(open ? 'tools' : null)}>
            <PopoverTrigger asChild>
              <button type="button" className="icon-btn" data-draft-tools="" aria-label={t('agents.draft.tools')} title={t('agents.draft.tools')}
                aria-expanded={panel === 'tools'}><Plus className="i" aria-hidden /></button>
            </PopoverTrigger>
            <PopoverContent data-draft-menu="" collisionPadding={12} aria-label={t('agents.draft.tools')}>
              <p>{t('agents.draft.tools')}</p>
              <button type="button" onClick={() => { setPanel(null); input.current?.click(); }}>
                <Paperclip aria-hidden />{t('agents.draft.attach')}
              </button>
              <button type="button" onClick={() => { setPanel(null); shell.openSettings('Providers'); }}>
                {t('agents.draft.manage')}
              </button>
            </PopoverContent>
          </Popover>
          {fullAuto ? (
            <Popover open={panel === 'approval'} onOpenChange={open => setPanel(open ? 'approval' : null)}>
              <PopoverTrigger asChild>
                <button type="button" className="chip-btn" data-draft-approval={approval} aria-label={t('agents.draft.approval')} title={t('agents.draft.approval')}
                  aria-expanded={panel === 'approval'}>
                  {approval === 'auto' ? <ShieldCheck className="i s" aria-hidden /> : <Shield className="i s" aria-hidden />}
                  <span>{approval === 'auto' ? t('agents.appr.chipAuto') : t('agents.draft.ask')}</span>
                </button>
              </PopoverTrigger>
              <PopoverContent data-draft-menu="" collisionPadding={12} aria-label={t('agents.draft.approval')}>
                <p>{t('agents.draft.approval')}</p>
                {(['ask', 'auto'] as const).map(value => <button key={value} type="button" data-draft-approval-choice={value}
                  aria-pressed={value === approval} title={value === 'ask' ? t('agents.draft.askHint') : undefined} onClick={() => { setPicked(value); setPanel(null); }}>
                  {value === 'auto' ? <ShieldCheck aria-hidden /> : <Shield aria-hidden />}
                  {value === 'auto' ? t('agents.appr.chipAuto') : t('agents.draft.ask')}
                  {value === approval && <Check aria-hidden />}
                </button>)}
              </PopoverContent>
            </Popover>
          ) : (
            // The server only takes "ask" unless full auto is allowed, so there is nothing to choose: a plain label, not a control.
            <span className="chip-btn" data-draft-approval="ask" title={t('agents.draft.approval')}>
              <Shield className="i s" aria-hidden />
              <span>{t('agents.draft.ask')}</span>
            </span>
          )}
          <span className="sp" />
          <Popover open={panel === 'provider'} onOpenChange={open => setPanel(open ? 'provider' : null)}>
            <PopoverTrigger asChild>
              <button type="button" className="chip-btn" data-draft-provider="" aria-label={t('agents.draft.provider') + ' · ' + providerName}>
                <span>{providerName}</span><ChevronDown className="i s" aria-hidden />
              </button>
            </PopoverTrigger>
            <PopoverContent data-draft-menu="" data-draft-picker="" align="end" collisionPadding={12} aria-label={t('agents.draft.provider')}>
              <header>{t('agents.draft.provider')}
                <button type="button" onClick={() => { setPanel(null); shell.openSettings('Providers'); }}>{t('agents.draft.manage')}</button>
              </header>
              <button type="button" aria-pressed={!selected} onClick={() => setProvider(null)}>
                <span data-draft-mark="" aria-hidden><NoeviaMark /></span>{t('agents.draft.auto')}{!selected && <Check aria-hidden />}
              </button>
              {registry.kind === 'loading' && <p role="status">{t('agents.harness.loading')}</p>}
              {registry.kind === 'missing' && <p>{t('agents.harness.missing')}</p>}
              {registry.kind === 'error' && <><p role="alert">{t('agents.harness.failed')}</p><button type="button" onClick={retry}>{t('common.tryAgain')}</button></>}
              {registry.kind === 'ready' && !choices.length && <p>{t('agents.harness.empty')}</p>}
              {choices.map(h => <button key={h.id} type="button" data-draft-harness={h.id}
                disabled={!taskHarnessOk(h.id) || !h.available || !(h.signedIn || h.localEndpoint)} aria-pressed={h.id === selected?.id}
                onClick={() => setProvider(h.id)}>
                <span data-draft-mark="" aria-hidden>
                  {initials(h.label)}
                </span>
                <span><bdi>{h.label}</bdi>
                  <small>{!taskHarnessOk(h.id) ? t('agents.draft.autoOnly') : !h.available ? harnessReasonText(h.reason) : h.signedIn ? t('agents.harness.signedIn')
                    : h.localEndpoint ? t('agents.harness.localEndpoint') : t('agents.harness.signedOut')}</small>
                </span>{h.id === selected?.id && <Check aria-hidden />}
              </button>)}
              <footer>
                <span id={effortName}>{t('agents.draft.effort')}</span>
                <div role="radiogroup" aria-labelledby={effortName}>
                  {(['auto', 'low', 'high'] as const).map(e => (
                    <label key={e}>
                      <input type="radio" name={effortName} value={e} data-draft-effort={e}
                        checked={effort === e} onChange={() => setEffort(e)} />
                      <span>{efforts[e]}</span>
                    </label>
                  ))}
                </div>
              </footer>
            </PopoverContent>
          </Popover>
          <button type="submit" className="send" data-draft-send="" disabled={!draft.trim() || sending} title={sending ? t('agents.draft.sending') : t('agents.draft.send')}
            aria-label={sending ? t('agents.draft.sending') : t('agents.draft.send')}><ArrowUp className="i s" aria-hidden /></button>
        </div>
      </form>
      {error && <p role="alert" data-draft-error="" data-agent-note="" className="under">{error}</p>}
      {startedRunId && (
        <p role="status" data-draft-status="" data-agent-note="" className="under">
          {t('agents.draft.started')}{' '}
          <a href={`#/agents/tasks/${encodeURIComponent(startedRunId)}`} data-draft-open-task="">{t('agents.draft.openTask')}</a>
        </p>
      )}
    </>
  );
}
