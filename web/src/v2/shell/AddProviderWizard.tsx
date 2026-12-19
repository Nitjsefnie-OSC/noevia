// Settings > Providers > "Add provider" (S5): three short steps instead of one long form.
//   1 Provider: a two-column grid of icons (the three subscription sign-ins, then every kind of AI service the form knew).
//   2 Identity: the name it will have in the list (and, for an administrator, whether everyone on the server may use it).
//   3 Config: "Sign in to X" starts the program's own official sign-in, exactly as the account card does (nothing here talks to
//     the account itself); "Configure manually" is the address and key of an OpenAI-style service, tested and then saved with the
//     requests as before, in the order the server allows (POST /api/providers, then POST /api/providers/test by the new id; a service that does not answer is
//     taken out again). A key is typed into a password box, sent once and cleared. Escape goes back a step, or out of the steps from the first.
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Cloud, Plug, Server } from 'lucide-react';
import type { CliName, CliProvider } from '../../shared/cli-providers-api';
import type { Provider } from '../../shared/types';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { SecretInput } from '../components/SecretInput';
import { useT } from '../i18n';
import '../i18n/account';
import '../i18n/common';
import '../i18n/engine';
import '../i18n/settings';
import { providerFailure, providerProblem, isNvidiaHost } from '../lib/connections-model';
import { plainError } from '../lib/errors';
import { providerPresets } from '../lib/setup-model';
import { cn } from '../lib/utils';
import { ProviderMark } from '../surfaces/CliProviders';
import { connectProvider, ProviderKept } from './ProvidersSection';

type Step = 1 | 2 | 3;
type Choice = 'manual';

type Tile = {
  id: string;
  /** The official-CLI sign-in this provider also has, if any. */
  cli?: CliName;
  label: string;
  url: string;
  icon: 'cloud' | 'server' | 'plug';
  /** Name the service gets in the list when none is typed. */
  name: string;
};

const note = 'text-xs text-fg-muted';
const CLI_URL: Partial<Record<CliName, string>> = {
  claude: 'https://api.anthropic.com/v1',
  codex: 'https://api.openai.com/v1',
  agy: 'https://generativelanguage.googleapis.com/v1beta/openai',
};
const SHORT_KEY: Record<'claude' | 'agy' | 'codex', 'ai.accounts.short.claude' | 'ai.accounts.short.agy' | 'ai.accounts.short.codex'> = {
  claude: 'ai.accounts.short.claude', agy: 'ai.accounts.short.agy', codex: 'ai.accounts.short.codex',
};
const SIGN_INS: readonly ('claude' | 'codex' | 'agy')[] = ['claude', 'codex', 'agy'];
const LOCAL_KINDS = new Set(['ollama', 'lmstudio', 'lemonade']);

const Field = ({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) => (
  <label className="flex min-w-0 flex-col gap-1.5 text-sm"><span className="text-xs text-fg-muted">{label}</span>{children}{hint && <span className={note}>{hint}</span>}</label>
);

function TileIcon({ tile }: { tile: Tile }) {
  if (tile.cli) return <ProviderMark cli={tile.cli} signedIn={false} />;
  const Icon = tile.icon === 'server' ? Server : tile.icon === 'cloud' ? Cloud : Plug;
  return <span aria-hidden className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-field text-fg-muted"><Icon strokeWidth={1.75} className="size-5" /></span>;
}

export function AddProviderWizard({ allowShared, cliProviders, signInsOn, onCancel, onConnected, onLeftBehind, onSignIn }: {
  allowShared: boolean;
  cliProviders: CliProvider[];
  /** Whether this server offers subscription sign-ins at all; off, the Claude, ChatGPT and Gemini tiles are key-only. */
  signInsOn: boolean;
  onCancel: () => void;
  onConnected: (created: Provider) => void;
  /** The service was saved, failed its test and could not be taken out again: the list must reload so it shows. */
  onLeftBehind?: () => void;
  /** Opens that account's own sign-in (or its card, when it is already signed in). */
  onSignIn: (cli: CliName) => void;
}) {
  const t = useT();
  const [step, setStep] = useState<Step>(1);
  const [tileId, setTileId] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [shared, setShared] = useState(false);
  const [choice, setChoice] = useState<Choice | null>(null);
  const [baseUrl, setBaseUrl] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [model, setModel] = useState('');
  const [context, setContext] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const box = useRef<HTMLDivElement>(null);
  const moved = useRef(false);
  const sending = useRef(false);
  const alert = useRef<HTMLParagraphElement>(null);
  // After a step changes, the cursor goes to that step's first control (the grid tile you came from when you go back), so a keyboard
  // or screen-reader user is not left on a button that has just left the page.
  useEffect(() => {
    if (!moved.current) return;
    const root = box.current;
    if (!root) return;
    const target = step === 1 ? (tileId ? root.querySelector<HTMLElement>(`[data-wizard-tile="${tileId}"]`) : null) ?? root.querySelector<HTMLElement>('[data-wizard-tile]')
      : root.querySelector<HTMLElement>('input:not([type=checkbox]), [data-wizard-signin]');
    target?.focus({ preventScroll: true });
  }, [step]); // eslint-disable-line react-hooks/exhaustive-deps
  // A refusal sits under a long form: bring it into view, so it is not missed below the fold.
  useEffect(() => { const el = alert.current; if (error && el && typeof el.scrollIntoView === 'function') el.scrollIntoView({ block: 'nearest' }); }, [error]);
  // The cursor starts on the first tile, so the keyboard is in the steps as soon as they open.
  useEffect(() => { box.current?.querySelector<HTMLElement>('[data-wizard-tile]')?.focus({ preventScroll: true }); }, []);

  const presets = providerPresets();
  const tiles: Tile[] = [
    ...SIGN_INS.map((cli): Tile => ({ id: `cli:${cli}`, cli, label: t(SHORT_KEY[cli]), url: CLI_URL[cli] ?? '', icon: 'cloud', name: t('settings.pm.wiz.apiName', { provider: t(SHORT_KEY[cli]) }) })),
    ...[...presets.filter((p) => p.id !== 'openai' && p.id !== 'custom'), ...presets.filter((p) => p.id === 'custom')].map((p): Tile => ({
      id: p.id, label: p.label, url: p.url, icon: p.id === 'custom' ? 'plug' : LOCAL_KINDS.has(p.id) ? 'server' : 'cloud', name: p.id === 'custom' ? '' : p.label,
    })),
  ];
  const tile = tiles.find((x) => x.id === tileId) ?? null;
  const cliRow = tile?.cli ? cliProviders.find((p) => p.cli === tile.cli) : undefined;
  const signedIn = cliRow?.state === 'signed_in';
  // A sign-in only leads somewhere when the server offers sign-ins, the program is there and it can start one (or the account is already in).
  const canSignIn = (x: Tile | null) => {
    if (!x?.cli || !signInsOn) return false;
    const row = cliProviders.find((p) => p.cli === x.cli);
    return !!row && (row.state === 'signed_in' || (row.installed && row.state !== 'not_installed' && row.canSignIn !== false));
  };
  const signInUsable = canSignIn(tile);

  const pick = (x: Tile) => {
    moved.current = true;
    // Nothing typed for one service follows the person to another: a key meant for one host is never sent to the next.
    setTileId(x.id); setName(x.name); setBaseUrl(x.url); setApiKey(''); setModel(''); setContext(''); setShared(false);
    setError(''); setChoice(canSignIn(x) ? null : 'manual'); setStep(2);
  };
  const back = () => { moved.current = true; setError(''); setStep((s) => (s > 1 ? ((s - 1) as Step) : s)); };
  const next = () => {
    if (step === 2 && !name.trim()) return;
    setError(''); setStep(3);
  };
  const connect = async () => {
    if (busy || sending.current) return;
    const problem = providerProblem({ label: name, baseUrl, apiKey, defaultModel: model, contextTokens: context });
    if (problem) { setError(problem); return; }
    sending.current = true; setBusy(true); setError('');
    try {
      const created = await connectProvider({ label: name, baseUrl, apiKey, model, context, shared: allowShared && shared });
      setApiKey('');
      onConnected(created);
    } catch (e) {
      if (e instanceof ProviderKept) { setError(providerFailure('kept')); onLeftBehind?.(); }
      else setError(plainError(e, providerFailure('connect')));
    }
    finally { sending.current = false; setBusy(false); }
  };

  const stepName = (n: Step) => t(n === 1 ? 'settings.pm.wiz.step1' : n === 2 ? 'settings.pm.wiz.step2' : 'settings.pm.wiz.step3');

  return (
    <div
      ref={box}
      data-add-wizard=""
      data-handles-escape=""
      data-wizard-step={step}
      className="flex min-w-0 flex-col gap-4"
      onKeyDown={(e) => {
        if (e.key !== 'Escape' || e.nativeEvent.isComposing) return;
        e.preventDefault(); e.stopPropagation();
        if (busy) return;
        if (step > 1) back(); else onCancel();
      }}
    >
      <header className="flex flex-col gap-1">
        <h2 className="text-base font-medium text-fg">{t('settings.pm.addTitle')}</h2>
        <ol aria-label={t('settings.pm.wiz.stepsAria')} className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-fg-muted">
          {([1, 2, 3] as Step[]).map((n) => (
            <li key={n} aria-current={n === step ? 'step' : undefined} className={cn('flex items-center gap-1.5', n === step && 'font-medium text-fg')}>
              <span aria-hidden className={cn('size-1.5 rounded-full', n <= step ? 'bg-brand' : 'bg-fg-subtle')} />
              {t('settings.pm.wiz.stepOf', { n, step: stepName(n) })}
            </li>
          ))}
        </ol>
      </header>

      {step === 1 && (
        <div className="flex flex-col gap-2">
          <p className="text-sm text-fg-muted">{t('settings.pm.wiz.pickHint')}</p>
          <ul role="list" aria-label={t('settings.pm.wiz.gridAria')} className="grid grid-cols-2 gap-2">
            {tiles.map((x) => (
              <li key={x.id} className="min-w-0">
                <button
                  type="button"
                  data-wizard-tile={x.id}
                  onClick={() => pick(x)}
                  className={cn(
                    'flex min-h-touch w-full min-w-0 cursor-pointer items-center gap-3 rounded-lg bg-surface p-2.5 text-left outline-none transition-colors duration-instant hover:bg-hover focus-visible:ring-2 focus-visible:ring-brand',
                    tileId === x.id && 'bg-selected',
                  )}
                >
                  <TileIcon tile={x} />
                  <span className="flex min-w-0 flex-col">
                    <span className="break-words text-sm font-medium leading-snug text-fg">{x.label}</span>
                    <span className="break-words text-xs leading-snug text-fg-muted">{x.cli && canSignIn(x) ? t('settings.pm.wiz.subSignIn') : x.id === 'custom' ? t('settings.pm.wiz.subCustom') : LOCAL_KINDS.has(x.id) ? t('settings.pm.wiz.subLocal') : t('settings.pm.wiz.subKey')}</span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
          <div className="flex flex-wrap gap-2"><Button type="button" variant="ghost" onClick={onCancel}>{t('common.cancel')}</Button></div>
        </div>
      )}

      {step === 2 && tile && (
        <form className="flex flex-col gap-3" onSubmit={(e) => { e.preventDefault(); next(); }} aria-label={stepName(2)}>
          <Field label={t('account.prov.name')} hint={tile.cli ? t('settings.pm.wiz.nameHintCli') : t('account.prov.nameHint')}>
            <Input value={name} maxLength={80} onChange={(e) => setName(e.target.value)} autoFocus />
          </Field>
          {allowShared && (
            <label className="flex min-h-touch items-start gap-2 py-1 text-sm">
              <input type="checkbox" className="mt-1" checked={shared} onChange={(e) => setShared(e.target.checked)} />
              <span>{t('account.prov.share')}<span className="block text-xs text-fg-subtle">{t('account.prov.shareHint')}</span></span>
            </label>
          )}
          <div className="flex flex-wrap gap-2">
            <Button type="submit" variant="brand" disabled={!name.trim()}>{t('common.continue')}</Button>
            <Button type="button" variant="ghost" onClick={back}>{t('common.back')}</Button>
            <Button type="button" variant="ghost" onClick={onCancel}>{t('common.cancel')}</Button>
          </div>
        </form>
      )}

      {step === 3 && tile && (
        <div className="flex flex-col gap-3">
          {tile.cli && !signInUsable && <p className={note}>{t(signInsOn ? 'settings.pm.wiz.noSignInMissing' : 'settings.pm.wiz.noSignInOff', { provider: tile.label })}</p>}
          {tile.cli && signInUsable && (
            <div className="flex flex-col gap-2">
              <p className={note}>{t('settings.pm.wiz.signInHint')}</p>
              <div className="flex flex-wrap gap-2">
                <Button type="button" variant="brand" data-wizard-signin="" onClick={() => onSignIn(tile.cli as CliName)}>
                  {signedIn ? t('settings.pm.wiz.openAccount', { provider: tile.label }) : t('ai.cli.signInNamed', { provider: tile.label })}
                </Button>
                {choice !== 'manual' && (
                  <Button type="button" variant="outline" data-wizard-choice="manual" onClick={() => setChoice('manual')}>{t('settings.pm.wiz.manual')}</Button>
                )}
              </div>
              {choice !== 'manual' && <p className={note}>{t('settings.pm.wiz.manualHint')}</p>}
            </div>
          )}

          {choice === 'manual' && (
            <form className="flex flex-col gap-3" onSubmit={(e) => { e.preventDefault(); void connect(); }} aria-label={t('settings.pm.wiz.manual')}>
              <Field label={t('account.prov.url')} hint={t('account.prov.urlHint')}>
                <Input value={baseUrl} autoCapitalize="none" autoCorrect="off" spellCheck={false} onChange={(e) => { setBaseUrl(e.target.value); setError(''); }} autoFocus />
              </Field>
              <Field label={t('account.prov.key')} hint={t('account.prov.keyHint')}>
                <SecretInput value={apiKey} onChange={(e) => setApiKey(e.target.value)} />
              </Field>
              <Field label={t('account.prov.model')} hint={t('account.prov.modelHint')}><Input value={model} onChange={(e) => setModel(e.target.value)} /></Field>
              <Field label={t('account.prov.context')} hint={t('account.prov.contextHint')}><Input inputMode="numeric" value={context} onChange={(e) => { setContext(e.target.value); setError(''); }} /></Field>
              {isNvidiaHost(baseUrl) && <p className={note}>{t('account.prov.nvidia')}</p>}
              {!allowShared && <p className={note}>{t('settings.pm.wiz.memberNote')}</p>}
              {error && <p ref={alert} role="alert" className="text-xs text-danger">{error}</p>}
              <div className="flex flex-wrap gap-2">
                {/* Not disabled while it works: a disabled button drops the cursor to the page, and Escape would then close Settings instead of going back. */}
                <Button type="submit" variant="brand" disabled={!baseUrl.trim()} aria-disabled={busy || undefined} className={busy ? 'opacity-50' : undefined}>{busy ? t('account.devices.connecting') : t('account.prov.connect')}</Button>
                <Button type="button" variant="ghost" disabled={busy} onClick={back}>{t('common.back')}</Button>
                <Button type="button" variant="ghost" disabled={busy} onClick={onCancel}>{t('common.cancel')}</Button>
              </div>
            </form>
          )}

          {choice !== 'manual' && (
            <div className="flex flex-wrap gap-2">
              <Button type="button" variant="ghost" onClick={back}>{t('common.back')}</Button>
              <Button type="button" variant="ghost" onClick={onCancel}>{t('common.cancel')}</Button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
