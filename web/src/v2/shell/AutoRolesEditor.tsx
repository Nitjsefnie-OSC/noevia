import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { TriangleAlert } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Section } from './settings-ui';
import { fetchAutoRoles, fetchInstalledModels, setAutoRoles } from '../../shared/api';
import { useModelsChanged } from '../../shared/models-changed';
import { invalidateModelReads } from '../../shared/model-reads';
import { notifyModelsChanged } from '../../shared/models-changed';
import { modelDisplayName } from '../../shared/model-display-name';
import type { InstalledModel } from '../../shared/types';
import {
  ROLE_ORDER, buildRolesBody, emptyDraft, isFailedLoad, isRefusal, isRequiredRole, mergeAfterRefresh, needsReplacing, parseRolesReply, refusalCauses, rejectedRoles,
  roleChoices, roleState, sameDraft, saveFailureKey, suggestFor,
  type RoleId, type RolesDraft, type RolesReply,
} from '../lib/auto-roles';
import '../i18n/common';
import '../i18n/settings';
import { useT, type V2Key } from '../i18n';

// Settings > Models & routing > Automatic roles (#3505). One picker per role, per account: saved with one whole-body PUT, because the
// server refuses the entire save when any role names a model its engine does not list, which includes a model another machine serves
// (see lib/auto-roles.ts). After any refused save both lists are read again, so the page never keeps failing on old data.

const roleName = (r: RoleId): V2Key => `settings.engine.role.${r}`;
const roleHelp = (r: RoleId): V2Key => `settings.engine.roles.help.${r}`;
const roleUnset = (r: Exclude<RoleId, 'fast' | 'smart'>): V2Key => `settings.engine.roles.unset.${r}`;

export function AutoRolesEditor() {
  const t = useT();
  const [reply, setReply] = useState<RolesReply | null>(null);
  const [rows, setRows] = useState<InstalledModel[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [saved, setSaved] = useState<RolesDraft>(emptyDraft());
  const [draft, setDraft] = useState<RolesDraft>(emptyDraft());
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [focusRole, setFocusRole] = useState<RoleId | null>(null);
  const selects = useRef<Partial<Record<RoleId, HTMLSelectElement | null>>>({});
  const uid = useId();

  const [modelsRev, setModelsRev] = useState(0);
  useModelsChanged(useCallback(() => setModelsRev((n) => n + 1), []));

  useEffect(() => {
    let live = true;
    Promise.all([fetchAutoRoles(), fetchInstalledModels()])
      .then(([raw, models]) => {
        if (!live) return;
        const parsed = parseRolesReply(raw);
        setReply(parsed); setRows(models);
        if (modelsRev === 0) { setSaved(parsed.roles); setDraft(parsed.roles); }
      })
      .catch(() => { if (live && modelsRev === 0) setFailed(true); });
    return () => { live = false; };
  }, [modelsRev]);

  useEffect(() => {
    if (!focusRole || busy) return; // a picker that is disabled while a save is still finishing cannot take focus
    selects.current[focusRole]?.focus();
    setFocusRole(null);
  }, [focusRole, busy]);

  const edit = useCallback((role: RoleId, value: string) => {
    setDraft((d) => ({ ...d, [role]: value }));
    setResult(null);
  }, []);

  if (failed) return <Section title={t('settings.engine.roles.title')}><p role="status" className="text-xs text-fg-muted">{t('settings.loadFailed')}</p></Section>;
  if (!reply || !rows) return <Section title={t('settings.engine.roles.title')} hint={t('settings.engine.roles.hint')}><p role="status" className="text-xs text-fg-muted">{t('common.loading')}</p></Section>;

  const choices = roleChoices(rows);
  const plan = buildRolesBody(draft, reply, rows);
  const dirty = !sameDraft(plan.body, saved);
  const blocked = plan.unresolved.length > 0;
  const blockedId = `${uid}-blocked`;

  /** The fixed sentence for a failed save. A refusal that the lists cannot explain names the roles the server's own refusal names (its text names the
   *  role, or the models, which are mapped back to the sent roles); when it does not tell them apart, every role that was sent: never "check each role". */
  const failureText = (e: unknown, sentRoles: RoleId[]) => {
    const key = saveFailureKey(e);
    if (key !== 'settings.engine.roles.errRejected' || !sentRoles.length) return t(key);
    const named = rejectedRoles(e, plan.body)?.filter((r) => sentRoles.includes(r)) ?? [];
    return t('settings.engine.roles.errRejectedRoles', { roles: (named.length ? named : sentRoles).map((r) => t(roleName(r))).join(', ') });
  };

  /** The server refused the save for what was in it: read both lists again, keep the person's picks that still work, and say which role needs a replacement. */
  const afterRefusal = async (e: unknown) => {
    invalidateModelReads();
    try {
      const [raw, models] = await Promise.all([fetchAutoRoles(), fetchInstalledModels()]);
      const parsed = parseRolesReply(raw);
      const merged = mergeAfterRefresh(saved, draft, parsed, models);
      setReply(parsed); setRows(models); setSaved(parsed.roles); setDraft(merged);
      // Name the roles of the body that was SENT (never the draft: a role the person only edited did not cause the refusal) that no longer work,
      // and EVERY kind of cause when several apply. Nothing found: the refusal still names the roles that were sent, never "check each role".
      const { machine, gone, notChat, sent } = refusalCauses(plan.body, parsed, models);
      const names = (list: RoleId[]) => list.map((r) => t(roleName(r))).join(', ');
      const focus = [...machine, ...gone, ...notChat].find(isRequiredRole) ?? machine[0] ?? gone[0] ?? notChat[0];
      const causes = [
        machine.length ? t('settings.engine.roles.errPartMachine', { roles: names(machine) }) : '',
        gone.length ? t('settings.engine.roles.errPartGone', { roles: names(gone) }) : '',
        notChat.length ? t('settings.engine.roles.errPartNotChat', { roles: names(notChat) }) : '',
      ].filter(Boolean);
      if (causes.length > 1) setResult({ ok: false, text: t('settings.engine.roles.errMulti', { problems: causes.join(' ') }) });
      else if (machine.length) setResult({ ok: false, text: t('settings.engine.roles.errMachine', { roles: names(machine) }) });
      else if (gone.length) setResult({ ok: false, text: t('settings.engine.roles.errGone', { roles: names(gone) }) });
      else if (notChat.length) setResult({ ok: false, text: t('settings.engine.roles.errNotChat', { roles: names(notChat) }) });
      else setResult({ ok: false, text: failureText(e, sent) });
      if (focus) setFocusRole(focus);
    } catch { setResult({ ok: false, text: failureText(e, ROLE_ORDER.filter((r) => plan.body[r] !== '')) }); }
  };

  const save = async () => {
    if (busy || blocked) return;
    setBusy(true); setResult(null);
    try {
      await setAutoRoles(plan.body);
      notifyModelsChanged();
      setSaved(plan.body); setDraft(plan.body);
      setReply((r) => (r ? { ...r, roles: plan.body, missing: {}, machine: {} } : r));
      setResult({ ok: true, text: t('settings.engine.roles.saved') });
      // Re-read quietly: the server's own view of what is missing, in case another change landed meanwhile.
      fetchAutoRoles().then((raw) => setReply((r) => { const next = parseRolesReply(raw); return r && sameDraft(next.roles, plan.body) ? next : r; })).catch(() => undefined);
    } catch (e) {
      // The edits that still work stay as they are, so the person can fix the rest and save again.
      if (isRefusal(e)) await afterRefusal(e); else setResult({ ok: false, text: t(saveFailureKey(e)) });
    } finally { setBusy(false); }
  };

  return (
    <Section title={t('settings.engine.roles.title')} hint={t('settings.engine.roles.hint')}>
      {choices.length === 0 && <p role="status" className="text-xs text-fg-muted">{t('settings.engine.roles.noModels')}</p>}
      <div className="flex flex-col gap-2">
        {ROLE_ORDER.map((role) => {
          const value = draft[role];
          const state = roleState(role, value, reply, rows);
          const fix = needsReplacing(state);
          const machine = state === 'machine' ? reply.machine[role] : undefined;
          const notChat = state === 'notChat';
          const options = roleChoices(rows, role);
          const held = rows.find((m) => m.name === value);
          const failedNow = !fix && !!held && isFailedLoad(held);
          const suggestion = fix ? suggestFor(role, draft, reply, rows) : null;
          const selectId = `${uid}-${role}`;
          const describedBy = [`${selectId}-help`, fix && `${selectId}-gone`, failedNow && `${selectId}-failed`].filter(Boolean).join(' ');
          const unsetLabel = isRequiredRole(role) ? '' : t(roleUnset(role as Exclude<RoleId, 'fast' | 'smart'>));
          const choiceText = (m: InstalledModel) => (isFailedLoad(m) ? t('settings.engine.roles.failedOption', { model: modelDisplayName(m.name) }) : modelDisplayName(m.name));
          return (
            <div key={role} data-role={role} className="flex min-w-0 flex-col gap-2 rounded-lg bg-surface p-3">
              <div className="flex min-w-0 flex-col">
                <label htmlFor={selectId} className="text-sm text-fg">{t(roleName(role))}</label>
                <span id={`${selectId}-help`} className="break-words text-xs text-fg-muted">{t(roleHelp(role))}</span>
              </div>
              <select id={selectId} ref={(el) => { selects.current[role] = el; }} value={value} disabled={busy} aria-describedby={describedBy}
                aria-invalid={fix || undefined} onChange={(e) => edit(role, e.target.value)}
                className="min-h-touch w-full min-w-0 rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand disabled:opacity-60">
                {isRequiredRole(role)
                  ? !value && <option value="" disabled>{t('settings.engine.roles.choose')}</option>
                  : <option value="">{unsetLabel}</option>}
                {state === 'gone' && <option value={value} disabled>{t('settings.engine.roles.goneOption', { model: modelDisplayName(value) })}</option>}
                {machine && <option value={value} disabled>{t('settings.engine.roles.machineOption', { model: modelDisplayName(value), machine: machine.machine || '—' })}</option>}
                {notChat && <option value={value} disabled>{t('settings.engine.roles.notChatOption', { model: modelDisplayName(value) })}</option>}
                {value && !fix && !options.some((m) => m.name === value) && <option value={value}>{modelDisplayName(value)}</option>}
                {options.map((m) => <option key={m.name} value={m.name}>{choiceText(m)}</option>)}
              </select>
              {failedNow && <p id={`${selectId}-failed`} className="break-words text-xs text-fg-muted">{t('settings.engine.roles.failedNote', { model: modelDisplayName(value) })}</p>}
              {fix && (
                <div id={`${selectId}-gone`} className="flex min-w-0 flex-col gap-2 rounded-md bg-danger/10 p-2.5 text-sm text-fg">
                  <p className="flex min-w-0 items-start gap-2">
                    <TriangleAlert aria-hidden className="mt-0.5 size-4 shrink-0 text-danger" strokeWidth={2} />
                    <span className="min-w-0 break-words">
                      <span className="font-medium">{machine ? t('settings.engine.roles.machineLabel') : notChat ? t('settings.engine.roles.notChatLabel') : t('settings.engine.roles.goneLabel')} </span>
                      {machine
                        ? t('settings.engine.roles.machine', { role: t(roleName(role)), model: modelDisplayName(value), machine: machine.machine || '—' })
                        : notChat
                          ? t('settings.engine.roles.notChat', { role: t(roleName(role)), model: modelDisplayName(value) })
                          : t('settings.engine.roles.gone', { role: t(roleName(role)), model: modelDisplayName(value) })}{' '}
                      {isRequiredRole(role) ? t('settings.engine.roles.goneRequired') : t('settings.engine.roles.goneOptional', { choice: unsetLabel })}
                    </span>
                  </p>
                  {suggestion && (
                    <Button variant="outline" size="sm" className="min-h-touch self-start" disabled={busy}
                      aria-label={t('settings.engine.roles.useFor', { model: modelDisplayName(suggestion), role: t(roleName(role)) })}
                      onClick={() => { edit(role, suggestion); setFocusRole(role); }}>
                      {t('settings.engine.roles.use', { model: modelDisplayName(suggestion) })}
                    </Button>
                  )}
                </div>
              )}
            </div>
          );
        })}
      </div>
      {blocked && (
        <p id={blockedId} role="status" className="text-xs text-fg-muted">
          {t('settings.engine.roles.blocked', { roles: plan.unresolved.map((r) => t(roleName(r))).join(', ') })}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2">
        <Button disabled={busy || blocked || !dirty} aria-describedby={blocked ? blockedId : undefined} className="min-h-touch" onClick={() => void save()}>
          {busy ? t('common.saving') : t('settings.engine.roles.save')}
        </Button>
        <Button variant="outline" className="min-h-touch" disabled={busy || sameDraft(draft, saved)} onClick={() => { setDraft(saved); setResult(null); }}>
          {t('settings.engine.roles.reset')}
        </Button>
      </div>
      {result && <p role={result.ok ? 'status' : 'alert'} className={cn('text-xs', result.ok ? 'text-fg-muted' : 'text-danger')}>{result.text}</p>}
    </Section>
  );
}
