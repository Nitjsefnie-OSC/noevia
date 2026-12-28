import { useState, type ReactNode } from 'react';
import { Brain, ChevronRight, Cloud, Eye, Gauge, Mic, Plus, RotateCcw, Search, ShieldCheck, Sparkles, Trash2, Zap, type LucideIcon } from 'lucide-react';
import { Button } from '../components/ui/button';
import type { HomeFacts, Room, Share } from '../data/models-home';
import { WRONG, type GroupId, type KindGroup, type KindRole, type RoleState } from '../data/model-kinds';
import { formatTime } from '../i18n/format';
import { useT, type V2Key } from '../i18n';
import '../i18n/engine';
import './models-home.css';

const ICON: Record<GroupId, LucideIcon> = { talks: Brain, finds: Search, sees: Eye, hears: Mic, acts: Zap, checks: ShieldCheck, cloud: Cloud };
const GIB = 1024 ** 3;
const gb = (n: number): string => (n / GIB >= 10 ? String(Math.round(n / GIB)) : (n / GIB).toFixed(1));

const State = ({ state }: { state: RoleState }) => { const t = useT(); return <span className="mh-state" data-state={state}><i aria-hidden /><span>{t(`engine.home.state.${state}` as V2Key)}</span></span>; };

/** The Models page (owner, Dec 27, 2026): one plain sentence, four things to do, then every kind of model with what really does it here. */
export function ModelsHome({ facts, onAdd, onFree, onAll, onCloud, onAgain, onLive }: { facts: HomeFacts; onAdd: () => void; onFree: () => void; onAll: () => void; onCloud: () => void; onAgain: () => void; /** Unset: this server has no live view. */ onLive?: () => void }) {
  const t = useT();
  const [open, setOpen] = useState<ReadonlySet<GroupId>>(new Set());
  const [panel, setPanel] = useState<'room' | 'novie' | null>(null);
  const broken = [...facts.groups.flatMap((g) => g.roles).filter((r) => WRONG.has(r.state)).map((r) => t(`engine.home.role.${r.id}` as V2Key)), ...facts.lost];
  const hers = (facts.helpers ?? []).filter((h) => h.usedBy.includes('novie'));
  const flip = (id: GroupId) => setOpen((o) => { const n = new Set(o); if (!n.delete(id)) n.add(id); return n; });
  const { cards, drive } = facts.room;
  const free = cards.length && cards.every((c) => c.used !== null && c.total !== null) ? cards.reduce((n, c) => n + c.total! - c.used!, 0) : null;
  const says = facts.stale ? t('engine.home.stale', { time: formatTime(new Date(facts.seen)) }) : broken.length ? t('engine.home.broken', { what: broken.join(', ') })
    : facts.loaded.length ? `${facts.allFine ? `${t('engine.home.fine')} ` : ''}${t(facts.asleep ? 'engine.home.asleep' : 'engine.home.answers', { model: facts.loaded.join(', ') })}` : t('engine.home.noneLoaded');
  return (
    <div data-models-home="" className="flex flex-col gap-3">
      <section className="mh-hero" data-ok={facts.allFine && !facts.stale ? '' : undefined} data-wrong={broken.length && !facts.stale ? '' : undefined}>
        <p role="status"><i aria-hidden />{says}</p>
        <p>{[free !== null ? t('engine.home.cardsFree', { free: gb(free) }) : null, drive?.free != null ? t('engine.home.driveFree', { free: gb(drive.free) }) : null].filter(Boolean).join(' ') || (facts.asking ? '\u00a0' : t('engine.home.roomUnknown'))}</p>
      </section>
      <section className="mh-acts" aria-label={t('engine.home.acts')}>
        <Act icon={Plus} id="add" title={t('engine.home.add')} says={t('engine.home.addSays')} onClick={onAdd} />
        <Act icon={Gauge} id="room" title={t('engine.home.room')} says={t('engine.home.roomSays')} open={panel === 'room'} onClick={() => setPanel(panel === 'room' ? null : 'room')} />
        <Act icon={Trash2} id="free" title={t('engine.home.free')} says={t('engine.home.freeSays')} onClick={onFree} />
        {hers.length > 0 && <Act icon={Sparkles} id="novie" title={t('engine.home.novie')} says={t('engine.home.novieSays')} open={panel === 'novie'} onClick={() => setPanel(panel === 'novie' ? null : 'novie')} />}
      </section>
      {panel === 'room' && <RoomPanel room={facts.room} onAgain={onAgain} onLive={onLive} />}
      {panel === 'novie' && <section className="mh-panel mh-pad" data-home-novie=""><ul>{hers.map((h) => <li key={h.name} className="mh-line"><span>{h.name}{h.where && <small data-helper-where={h.where}>{t(`engine.home.where.${h.where}` as V2Key)}</small>}</span><State state={h.state} /></li>)}</ul></section>}
      <section className="mh-panel" aria-label={t('engine.home.kinds')}>
        {facts.groups.map((g) => <Group key={g.id} group={g} open={open.has(g.id)} onFlip={() => flip(g.id)} onAdd={onAdd} />)}
        <button type="button" className="mh-row" data-home-group="cloud" onClick={onCloud}>
          <span className="mh-ic"><Cloud className="size-4" strokeWidth={1.6} aria-hidden /></span>
          <span className="mh-name"><b>{t('engine.home.group.cloud')}</b><small>{t('engine.home.cloudSays')}</small></span>
          <span className="mh-main">{t('engine.home.cloudMain')}</span><span /><ChevronRight className="mh-chev size-4" aria-hidden />
        </button>
      </section>
      <button type="button" className="mh-panel mh-all" data-home-all="" onClick={onAll}><span><b>{t('engine.home.all')}</b> <small className="tabular-nums">{facts.count}</small></span><ChevronRight className="mh-chev size-4" aria-hidden /></button>
    </div>
  );
}

function Act({ icon: Icon, id, title, says, open, onClick }: { icon: LucideIcon; id: string; title: string; says: string; open?: boolean; onClick: () => void }) {
  return <button type="button" className="mh-act" data-home-act={id} aria-expanded={open} onClick={onClick}><Icon className="size-5" strokeWidth={1.6} aria-hidden /><span><b>{title}</b><small>{says}</small></span></button>;
}

function Group({ group: g, open, onFlip, onAdd }: { group: KindGroup; open: boolean; onFlip: () => void; onAdd: () => void }) {
  const t = useT();
  const Icon = ICON[g.id];
  return (
    <div className="mh-group" data-open={open ? '' : undefined}>
      <button type="button" className="mh-row" data-home-group={g.id} aria-expanded={open} aria-controls={open ? `mh-${g.id}` : undefined} onClick={onFlip}>
        <span className="mh-ic"><Icon className="size-4" strokeWidth={1.6} aria-hidden /></span>
        <span className="mh-name"><b>{t(`engine.home.group.${g.id}` as V2Key)}</b><small>{t(`engine.home.groupSays.${g.id}` as V2Key)}</small></span>
        <span className="mh-main">{g.main.join(', ')}</span><State state={g.state} /><ChevronRight className="mh-chev size-4" aria-hidden />
      </button>
      {open && <ul id={`mh-${g.id}`} className="mh-roles">{g.roles.map((r) => <Role key={r.id} role={r} onAdd={onAdd} />)}</ul>}
    </div>
  );
}

function Role({ role: r, onAdd }: { role: KindRole; onAdd: () => void }) {
  const t = useT();
  const name = t(`engine.home.role.${r.id}` as V2Key);
  const models: ReactNode = r.models.length ? r.models.map((m, i) => <span key={m.full || m.name || i} title={m.full || undefined}>{i > 0 && ', '}{m.name || t(r.id === 'draft' ? 'engine.home.drafting' : 'engine.home.nameless')}</span>)
    : r.state === 'rules' ? t('engine.home.rules') : null;
  return (
    <li className="mh-role" data-home-role={r.id} data-state={r.state}>
      <details><summary>{name}</summary><p>{t(`engine.home.what.${r.id}` as V2Key)}</p></details>
      <span className="mh-main">{models}</span>
      {r.state === 'none' && r.id !== 'brain' ? <Button variant="link" size="sm" className="mh-find h-auto px-0" aria-label={`${t('engine.home.find')}: ${name}`} onClick={onAdd}>{t('engine.home.find')}</Button> : <State state={r.state} />}
    </li>
  );
}

function Bar({ label, share }: { label: string; share: Share }) {
  const t = useT();
  const { used, total } = share;
  return (
    <li className="mh-bar">
      <span>{label}</span><span className="tabular-nums">{used !== null && total !== null ? t('engine.home.usedOf', { used: gb(used), total: gb(total) }) : t('engine.home.state.unknown')}</span>
      {used !== null && total !== null && total > 0 && <i aria-hidden><b style={{ width: `${Math.min(100, (used / total) * 100)}%` }} /></i>}
    </li>
  );
}

/** Only what was measured, with the time it was measured at. */
function RoomPanel({ room, onAgain, onLive }: { room: Room; onAgain: () => void; onLive?: () => void }) {
  const t = useT();
  const { drive } = room;
  return (
    <section className="mh-panel mh-pad" data-home-room="">
      <ul>
        {room.cards.map((c, i) => <Bar key={i} label={room.cards.length > 1 ? t('engine.home.card', { n: String(i + 1) }) : t('engine.home.cardOne')} share={c} />)}
        {room.ram && <Bar label={t('engine.home.memory')} share={room.ram} />}
        {drive && <Bar label={t('engine.home.drive')} share={{ total: drive.total, used: drive.total !== null && drive.free !== null ? drive.total - drive.free : null }} />}
        <li className="mh-bar"><span>{t('engine.home.speed')}</span><span className="tabular-nums">{room.speed !== null ? t('engine.home.speedIs', { n: String(Math.round(room.speed)) }) : t(room.at ? 'engine.home.speedNone' : 'engine.home.state.unknown')}</span></li>
      </ul>
      <p className="mh-when"><span>{room.at && t('engine.home.readAt', { time: formatTime(new Date(room.at)) })}</span>{onLive && <Button variant="link" size="sm" className="mh-find h-auto px-0" data-engine-open-live="" onClick={onLive}>{t('engine.home.live')}</Button>}<Button variant="link" size="sm" className="mh-find h-auto px-0" data-home-again="" onClick={onAgain}><RotateCcw className="size-3.5" aria-hidden /> {t('engine.home.again')}</Button></p>
    </section>
  );
}
