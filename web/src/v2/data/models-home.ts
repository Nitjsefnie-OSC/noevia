// What the Models page reads: the installed models, the services, the helpers, the cards and the drive. Each part fails alone.
import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch, fetchInstalledModels } from '../../shared/api';
import { fetchAssignments } from '../../shared/models/assignments';
import type { InstalledModel } from '../../shared/types';
import { fetchDevices } from './engine-devices';
import { engineGpus, engineMachine, engineRam } from './engine-health';
import { siliconFrame } from './engine-silicon';
import { WRONG, modelKinds, parseHelpers, type Helper, type KindGroup } from './model-kinds';

export interface Share { used: number | null; total: number | null }
export interface Room { cards: (Share & { name: string })[]; ram: Share | null; drive: { free: number | null; total: number | null } | null; speed: number | null; at: string | null; /** Loaded models a speed helper works for. */ helped: string[] }
export interface HomeFacts { groups: KindGroup[]; /** What answers here: loaded, or asleep until the next message. */ loaded: string[]; asleep: boolean; /** Everything the page speaks of was answered for, and nothing is wrong. */ allFine: boolean; /** Helpers of no kind on this page that are wrong. */ lost: string[]; /** When this was read; `stale`: reading it again failed since. */ seen: number; stale: boolean; helpers: Helper[] | null; room: Room; /** Part of the room was refused and is being asked for once more. */ asking: boolean; count: number }
/** `absent`: this server doesn't say what its services use, so there is no such page. */
export type Home = { state: 'reading' } | { state: 'absent' } | { state: 'failed' } | ({ state: 'ready' } & HomeFacts);

/** A busy server refuses one of several questions at once: what is missing is asked for once more, after this. */
const AGAIN_MS = 2500;
const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);

async function readDrive(): Promise<Room['drive']> {
  const r = await apiFetch('/api/model-manager/overview').catch(() => null);
  const disk = r?.ok ? ((await r.json().catch(() => null)) as { modelsDir?: { disk?: Record<string, unknown> } } | null)?.modelsDir?.disk : null;
  return disk ? { free: num(disk.free), total: num(disk.total) } : null;
}
async function readRoom(): Promise<Room> {
  const [devices, drive] = await Promise.all([fetchDevices().catch(() => null), readDrive()]);
  const reading = devices?.available ? devices.reading : null, machine = reading ? engineMachine(reading, null) : null, ram = machine ? engineRam(machine) : null;
  return {
    cards: machine ? engineGpus(machine).inference.map((d) => ({ name: d.name ?? d.id, used: d.memUsedBytes ?? null, total: d.memTotalBytes ?? null })) : [],
    ram: ram ? { used: ram.memUsedBytes ?? null, total: ram.memTotalBytes ?? null } : null,
    drive, speed: siliconFrame(reading, true).tokensPerSecond, at: reading?.measuredAt ?? null,
    helped: (reading?.activity ?? []).filter((a) => a.model && a.slots?.some((x) => (x.drafted ?? 0) > 0)).map((a) => a.model!),
  };
}
async function readHelpers(): Promise<Helper[] | null> {
  const r = await apiFetch('/api/models/helpers').catch(() => null);
  return r?.ok ? parseHelpers(await r.json().catch(() => null)) : null;
}

export function useModelsHome(on: boolean): { home: Home; reload: () => void } {
  const [home, setHome] = useState<Home>({ state: 'reading' });
  const asked = useRef(0);
  const reload = useCallback(() => {
    if (!on) return;
    const mine = ++asked.current;
    void (async () => {
      const services = await fetchAssignments().catch((e: Error) => (/HTTP 40[0-9]/.test(e.message) ? 'absent' as const : 'failed' as const));
      if (mine !== asked.current) return;
      if (services === 'absent' || (services !== 'failed' && services.available === false)) { setHome({ state: 'absent' }); return; }
      const failed = () => setHome((h) => (h.state === 'ready' ? { ...h, stale: true } : { state: 'failed' }));
      if (services === 'failed') { failed(); return; }
      const [installed, helpers, room] = await Promise.all([fetchInstalledModels().catch(() => null as InstalledModel[] | null), readHelpers(), readRoom()]);
      if (mine !== asked.current) return;
      if (!installed) { failed(); return; }
      const show = (room: Room, asking = false) => {
        const groups = modelKinds(installed, services.services, helpers, room.helped);
        const roles = groups.flatMap((g) => g.roles), brain = groups[0]!.roles[0]!.models, up = brain.filter((m) => m.state === 'ready' || m.state === 'waiting');
        const awake = up.filter((m) => m.state === 'ready');
        const lost = (helpers ?? []).filter((h) => WRONG.has(h.state) && !roles.some((r) => h.roles.includes(r.id))).map((h) => h.name);
        const allFine = !!helpers && up.length > 0 && !lost.length && !helpers.some((h) => h.state === 'unknown') && !roles.some((r) => WRONG.has(r.state) || r.state === 'switching' || r.state === 'loading' || (r.state === 'unknown' && r.id !== 'draft'));
        setHome({ state: 'ready', seen: Date.now(), stale: false, groups, helpers, room, asking, lost, allFine, asleep: up.length > 0 && !awake.length, loaded: (awake.length ? awake : up).map((m) => m.name), count: installed.filter((m) => !m.missingFile).length + (helpers?.length ?? 0) });
      };
      const whole = !!room.drive && !!room.at;
      show(room, !whole);
      if (whole) return;
      await new Promise((r) => { setTimeout(r, AGAIN_MS); });
      if (mine !== asked.current) return;
      const more = await readRoom();
      if (mine === asked.current) show({ ...(more.at ? more : room), drive: more.drive ?? room.drive });
    })();
  }, [on]);
  useEffect(() => { if (on) reload(); return () => { asked.current += 1; }; }, [on, reload]);
  return { home, reload };
}
