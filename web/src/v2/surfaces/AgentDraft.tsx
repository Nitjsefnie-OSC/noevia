import { useId, useRef, useState } from 'react';
import { ArrowUp, Check, ChevronDown, Copy, Eye, FileText, Paperclip, Plus, Shield, X } from 'lucide-react';
import { NoeviaMark } from '../components/NoeviaMark';
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogTitle } from '../components/ui/dialog';
import { Popover, PopoverContent, PopoverTrigger } from '../components/ui/popover';
import { useShell } from '../shell/shell-context';
import { useT } from '../i18n';
import { harnessReasonText, useHarnesses } from './AgentHarnesses';
import '../i18n/agents';
import '../i18n/common';
import './agent-draft.css';

type Effort = 'auto' | 'low' | 'high';

function initials(label: string) {
  const words = label.trim().split(/\s+/);
  return (words.length > 1 ? [words[0], words[words.length - 1]] : words)
    .map(word => Array.from(word)[0]).join('');
}

// An in-memory plan. Neither the policy preferences nor the contents are sent to the runner.
export function AgentDraft() {
  const t = useT();
  const shell = useShell();
  const input = useRef<HTMLInputElement>(null);
  const [draft, setDraft] = useState('');
  const [files, setFiles] = useState<string[]>([]);
  const [readOnly, setReadOnly] = useState(false);
  const [provider, setProvider] = useState<string | null>(null);
  const effortName = useId();
  const [effort, setEffort] = useState<Effort>('auto');
  const [panel, setPanel] = useState<'tools' | 'approval' | 'provider' | null>(null);
  const [review, setReview] = useState(false);
  const [copyState, setCopyState] = useState<'copy' | 'copied' | 'copyFailed'>('copy');
  const [registry, retry] = useHarnesses();
  const choices = registry.kind === 'ready' ? registry.harnesses : [];
  const selected = choices.find(h => h.id === provider && h.available && (h.signedIn || h.localEndpoint));
  const providerName = selected?.label ?? t('agents.draft.auto');
  const approval = readOnly ? t('agents.draft.readOnly') : t('agents.draft.askLong');
  const efforts = { auto: t('agents.draft.auto'), low: t('agents.draft.low'), high: t('agents.draft.high') };
  const plan = [
    draft.trim(), '',
    t('agents.draft.provider') + ' · ' + providerName,
    t('agents.draft.effort') + ' · ' + efforts[effort],
    t('agents.draft.approval') + ' · ' + approval,
    ...(files.length ? ['', t('agents.draft.fileNote'), ...files] : []),
  ].join('\n');
  const showReview = () => {
    setPanel(null);
    setCopyState('copy');
    setReview(true);
  };
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(plan);
      setCopyState('copied');
    } catch {
      setCopyState('copyFailed');
    }
  };

  return (
    <>
      <div data-agent-composer="" data-draft="" data-active={draft.trim() ? '' : undefined}>
        <label className="sr-only" htmlFor="agent-home-draft">{t('agents.home.draftLabel')}</label>
        <textarea id="agent-home-draft" rows={2} aria-describedby="draft-notice" autoComplete="off"
          value={draft} onChange={e => setDraft(e.target.value)} placeholder={t('agents.draft.placeholder')} />
        <input type="file" multiple hidden ref={input} onChange={e => {
          const names = Array.from(e.currentTarget.files ?? [], file => file.name);
          setFiles(prev => [...new Set([...prev, ...names])]);
          e.currentTarget.value = '';
        }} />
        {files.length > 0 && <div data-draft-files="">
          {files.map(name => <button key={name} type="button" aria-label={t('agents.draft.remove', { name })}
            onClick={() => setFiles(prev => prev.filter(file => file !== name))}>
            <FileText aria-hidden /><bdi>{name}</bdi><X aria-hidden />
          </button>)}
        </div>}
        <div data-agent-composer-row="">
          <button type="button" data-draft-attach="" aria-label={t('agents.draft.attach')} title={t('agents.draft.attach')}
            onClick={() => input.current?.click()}><Paperclip aria-hidden /></button>
          <Popover open={panel === 'tools'} onOpenChange={open => setPanel(open ? 'tools' : null)}>
            <PopoverTrigger asChild>
              <button type="button" data-draft-tools="" aria-label={t('agents.draft.tools')} title={t('agents.draft.tools')}><Plus aria-hidden /></button>
            </PopoverTrigger>
            <PopoverContent data-draft-menu="" align="start" collisionPadding={12} aria-label={t('agents.draft.tools')}>
              <button type="button" onClick={showReview} disabled={!draft.trim()}><Eye aria-hidden />{t('agents.draft.review')}</button>
              <button type="button" onClick={() => { setPanel(null); input.current?.click(); }}><Paperclip aria-hidden />{t('agents.draft.attach')}</button>
              {files.length > 0 && <button type="button" onClick={() => { setFiles([]); setPanel(null); }}><X aria-hidden />{t('agents.draft.clear')}</button>}
              <p>{draft.trim() ? t('agents.draft.fileNote') : t('agents.draft.noText')}</p>
            </PopoverContent>
          </Popover>
          <Popover open={panel === 'approval'} onOpenChange={open => setPanel(open ? 'approval' : null)}>
            <PopoverTrigger asChild>
              <button type="button" data-draft-approval="" aria-label={t('agents.draft.approval') + ' · ' + approval} title={approval}>
                {readOnly ? <Eye aria-hidden /> : <Shield aria-hidden />}
                <span data-wide="">{approval}</span><span data-short="">{readOnly ? approval : t('agents.draft.ask')}</span>
              </button>
            </PopoverTrigger>
            <PopoverContent data-draft-menu="" collisionPadding={12} aria-label={t('agents.draft.approval')}>
              <p>{t('agents.draft.approval')}</p>
              {[false, true].map(value => <button key={String(value)} type="button" data-draft-readonly={value ? '' : undefined}
                aria-pressed={value === readOnly} onClick={() => { setReadOnly(value); setPanel(null); }}>
                {value ? <Eye aria-hidden /> : <Shield aria-hidden />}
                {value ? t('agents.draft.readOnly') : t('agents.draft.askLong')}
                {value === readOnly && <Check aria-hidden />}
              </button>)}
              <p>{t('agents.draft.notice')}</p>
            </PopoverContent>
          </Popover>
          <Popover open={panel === 'provider'} onOpenChange={open => setPanel(open ? 'provider' : null)}>
            <PopoverTrigger asChild>
              <button type="button" data-draft-provider="" aria-label={t('agents.draft.provider') + ' · ' + providerName}>
                <span>{providerName}</span><ChevronDown aria-hidden />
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
                disabled={!h.available || !(h.signedIn || h.localEndpoint)} aria-pressed={h.id === selected?.id}
                onClick={() => setProvider(h.id)}>
                <span data-draft-mark="" aria-hidden>
                  {initials(h.label)}
                </span>
                <span><bdi>{h.label}</bdi>
                  <small>{!h.available ? harnessReasonText(h.reason) : h.signedIn ? t('agents.harness.signedIn')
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
          <button type="button" data-draft-review="" disabled={!draft.trim()} onClick={showReview}
            title={t('agents.draft.review')} aria-label={t('agents.draft.review')}><ArrowUp aria-hidden /></button>
        </div>
      </div>
      <p id="draft-notice" data-agent-note=""><span data-agent-preview="">{t('agents.draft.preview')}</span>
        {files.length ? t('agents.draft.fileNote') : t('agents.draft.notice')}
      </p>
      <Dialog open={review} onOpenChange={setReview}>
        <DialogContent data-draft-summary="">
          <DialogTitle>{t('agents.draft.review')}</DialogTitle>
          <DialogDescription>{t('agents.draft.notice')}</DialogDescription>
          <pre tabIndex={0} aria-label={t('agents.draft.details')}>{plan}</pre>
          <footer>
            <DialogClose data-draft-close="">{t('common.close')}</DialogClose>
            <button type="button" onClick={copy}><Copy aria-hidden /><span aria-live="polite">
              {copyState === 'copied' ? t('agents.draft.copied') : t('agents.draft.copy')}
            </span></button>
          </footer>
          {copyState === 'copyFailed' && <p role="status">{t('agents.draft.copyFailed')}</p>}
        </DialogContent>
      </Dialog>
    </>
  );
}
