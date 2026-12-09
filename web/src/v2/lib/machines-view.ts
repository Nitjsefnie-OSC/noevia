import type { Machine, MachineHealthState, MachineService, MachineServiceId, MachinesView } from '../../shared/machines-api';

/** Extract a normalised host (lowercase hostname or IP without scheme/port/path) for address comparison and fallback labels. */
export function hostOfAddress(address?: string | null): string | null {
  const raw = typeof address === 'string' ? address.trim() : '';
  if (!raw) return null;
  try {
    const u = new URL(/^[a-z]+:\/\//i.test(raw) ? raw : `http://${raw}`);
    if (u.hostname) return u.hostname.toLowerCase();
  } catch { /* fall through */ }
  const bare = raw.replace(/^[a-z]+:\/\//i, '').split('/')[0].split(':')[0].trim().toLowerCase();
  return bare || null;
}

function combineHealth(a?: MachineHealthState, b?: MachineHealthState): MachineHealthState | undefined {
  if (!a) return b;
  if (!b) return a;
  if (a === 'down' || b === 'down') return 'down';
  if (a === 'unreachable' || b === 'unreachable') return 'unreachable';
  if (a === 'up' || b === 'up') return 'up';
  return a;
}

export interface MergedMachinesView extends MachinesView {
  /** Maps any merged-away machine id (such as 'local') to the surviving machine id. */
  idMap: Record<string, string>;
}

/** Merge a built-in machine record with an added machine record when they share the same normalised host/address
 *  (for example, the built-in local engine pointing at 10.250.0.133 and an added machine card for 10.250.0.133).
 *  When the server already merged them (S1-BE), this is a clean pass-through. */
export function mergeDuplicateMachines(view: MachinesView): MergedMachinesView {
  const idMap: Record<string, string> = {};
  const machineHost = (m: Machine): string | null => {
    const direct = hostOfAddress(m.address) ?? hostOfAddress(m.host);
    if (direct) return direct;
    const sv = view.services.find((s) => (s.host === m.id || s.machine === m.id || (m.builtIn && s.machine === 'local')) && (s.where || s.url));
    return hostOfAddress(sv?.where) ?? hostOfAddress(sv?.url);
  };

  const out: Machine[] = [];
  const byHost = new Map<string, number>();
  const healthMap: Record<string, MachineHealthState> = { ...(view.health?.machines ?? {}) };

  for (const m of view.machines) {
    const h = machineHost(m);
    const existingIdx = h ? byHost.get(h) : undefined;
    if (existingIdx !== undefined) {
      const prev = out[existingIdx];
      // Prefer a real named machine record (e.g. an added named card over an unnamed built-in local card).
      const preferNew = !prev.name?.trim() && !!m.name?.trim();
      const keptId = preferNew ? m.id : prev.id;
      const droppedId = preferNew ? prev.id : m.id;
      idMap[droppedId] = keptId;
      for (const [k, v] of Object.entries(idMap)) if (v === droppedId) idMap[k] = keptId;
      const mergedServices = Array.from(new Set<MachineServiceId>([...prev.services, ...m.services]));
      const mergedRoles = Array.from(new Set([...(prev.roles ?? []), ...(m.roles ?? [])]));
      const mergedHealth = combineHealth(healthMap[prev.id], healthMap[m.id]);
      if (mergedHealth) healthMap[keptId] = mergedHealth;
      out[existingIdx] = {
        ...prev,
        ...(preferNew ? m : {}),
        id: keptId,
        builtIn: Boolean(prev.builtIn || m.builtIn),
        name: (preferNew ? m.name : prev.name)?.trim() || (preferNew ? prev.name : m.name)?.trim() || null,
        address: (preferNew ? m.address : prev.address) || (preferNew ? prev.address : m.address) || null,
        host: (preferNew ? m.host : prev.host) || (preferNew ? prev.host : m.host) || null,
        ...(mergedRoles.length ? { roles: mergedRoles } : {}),
        services: mergedServices,
      };
    } else {
      if (h) byHost.set(h, out.length);
      out.push({ ...m, services: [...m.services] });
    }
  }

  const resolveId = (id: string) => idMap[id] ?? id;
  const services: MachineService[] = view.services.map((sv) => ({
    ...sv,
    machine: resolveId(sv.machine),
    ...(sv.host ? { host: resolveId(sv.host) } : {}),
  }));

  return {
    machines: out,
    services,
    ...(view.health ? { health: { ...view.health, machines: healthMap } } : {}),
    idMap,
  };
}

export type MachineRoleKind = 'server' | 'engine' | 'legacy-local' | 'other';

/** Single owner of host/machine identity classification across S1-BE ('server' vs 'engine') and legacy ('local') payloads. */
export function machineRoleKind(m: Pick<Machine, 'id' | 'builtIn' | 'kind' | 'engineHost' | 'roles'>): MachineRoleKind {
  if (m.kind === 'server' || m.id === 'web') return 'server';
  if (m.engineHost === true || m.roles?.includes('engine') || (m.id === 'engine' && m.builtIn === true)) return 'engine';
  if (m.builtIn === true) return 'legacy-local';
  return 'other';
}

/** True for the web app server host (and legacy 'local' which hosted both app and engine). */
export function isAppServer(m: Pick<Machine, 'id' | 'builtIn' | 'kind' | 'engineHost' | 'roles'>): boolean {
  const k = machineRoleKind(m);
  return k === 'server' || k === 'legacy-local';
}

/** True for the primary inference engine host (and legacy 'local'). */
export function isEngineHost(m: Pick<Machine, 'id' | 'builtIn' | 'kind' | 'engineHost' | 'roles'>): boolean {
  const k = machineRoleKind(m);
  return k === 'engine' || k === 'legacy-local';
}

/** Tooltip key for a machine card title: 'Primary — this app runs here' only for the app server, 'Inference engine host' for the engine host. */
export function machineTitleTipKey(m: Pick<Machine, 'id' | 'builtIn' | 'kind' | 'engineHost' | 'roles'>): 'engine.mach.primaryTip' | 'engine.mach.engineTip' | null {
  const k = machineRoleKind(m);
  if (k === 'server' || k === 'legacy-local') return 'engine.mach.primaryTip';
  if (k === 'engine') return 'engine.mach.engineTip';
  return null;
}

/** Real display name for a machine card: prefers explicit name, then hostname/host/address, never "This machine" or "This server". */
export function machineDisplayName(
  m: Pick<Machine, 'id' | 'builtIn' | 'name' | 'hostname' | 'address' | 'host'>,
  services: readonly MachineService[] = [],
  fallback = 'Primary host',
): string {
  if (m.name && m.name.trim()) return m.name.trim();
  if (m.hostname && m.hostname.trim()) return m.hostname.trim();
  if (m.host && m.host.trim() && m.host !== 'local' && m.host !== 'web') return m.host.trim();
  const addrHost = hostOfAddress(m.address);
  if (addrHost) return addrHost;
  const sv = services.find((s) => (s.host === m.id || s.machine === m.id || (m.builtIn && s.machine === 'local')) && (s.where || s.url));
  const svHost = hostOfAddress(sv?.where) ?? hostOfAddress(sv?.url);
  if (svHost) return svHost;
  return fallback;
}

/** Which services belong on a given machine card (works for both S1-BE `host` and legacy `machine` fields). */
export function servicesOnMachine(m: Machine, services: readonly MachineService[], idMap: Record<string, string> = {}): MachineService[] {
  const ownerOf = (sv: MachineService) => {
    const raw = sv.host ?? sv.machine;
    return idMap[raw] ?? raw;
  };
  return services.filter((sv) => {
    const owner = ownerOf(sv);
    return owner === m.id || (m.builtIn && !sv.host && owner === 'local');
  });
}

/** Real host label for a service row in "Who answers what" (reads new `sv.host`/`sv.where` first, falls back to machine record/address, never "This server"). */
export function serviceHostLabel(sv: MachineService, view: MergedMachinesView, fallback = 'Primary host'): string {
  const resolve = (id: string) => view.idMap[id] ?? id;
  if (sv.host) {
    const hostId = resolve(sv.host);
    const matched = view.machines.find((m) => m.id === hostId);
    if (matched) return machineDisplayName(matched, view.services, fallback);
    if (sv.where && sv.where.trim()) {
      const byWhere = view.machines.find((m) => hostOfAddress(m.address) === hostOfAddress(sv.where));
      if (byWhere) return machineDisplayName(byWhere, view.services, fallback);
      return hostOfAddress(sv.where) ?? sv.where.trim();
    }
    if (hostId !== 'local' && hostId !== 'web') return hostId;
  }
  const machId = resolve(sv.machine);
  const found = view.machines.find((m) => m.id === machId) ?? (machId === 'local' ? view.machines.find((m) => m.builtIn) : undefined);
  if (found) return machineDisplayName(found, view.services, fallback);
  const urlHost = hostOfAddress(sv.where) ?? hostOfAddress(sv.url);
  if (urlHost) return urlHost;
  return machId && machId !== 'local' && machId !== 'web' ? machId : fallback;
}

/** The real host name of the inference engine from `/api/models/machines` (null if unknown, never hard-coded). */
export function engineHostName(view: MachinesView | null): string | null {
  if (!view || view.machines.length === 0) return null;
  const merged = mergeDuplicateMachines(view);
  const byEngine = merged.machines.find((m) => isEngineHost(m) && m.kind !== 'server' && m.id !== 'local');
  if (byEngine) {
    const name = byEngine.name?.trim() || byEngine.hostname?.trim() || hostOfAddress(byEngine.address) || (byEngine.host && byEngine.host !== 'local' && byEngine.host !== 'web' ? byEngine.host.trim() : null);
    if (name) return name;
  }
  const chatSvc = merged.services.find((s) => s.id === 'chatSmart' || s.id === 'chatFast');
  if (chatSvc) {
    const ownerId = merged.idMap[chatSvc.host ?? chatSvc.machine] ?? (chatSvc.host ?? chatSvc.machine);
    const owner = merged.machines.find((m) => m.id === ownerId) ?? (ownerId === 'local' ? merged.machines.find((m) => isEngineHost(m)) : undefined);
    if (owner) {
      const name = owner.name?.trim() || owner.hostname?.trim() || hostOfAddress(owner.address) || hostOfAddress(chatSvc.where) || hostOfAddress(chatSvc.url);
      if (name) return name;
    }
    const where = hostOfAddress(chatSvc.where) ?? hostOfAddress(chatSvc.url);
    if (where) return where;
  }
  const legacyLocal = merged.machines.find((m) => isEngineHost(m));
  if (legacyLocal) {
    return legacyLocal.name?.trim() || legacyLocal.hostname?.trim() || hostOfAddress(legacyLocal.address) || null;
  }
  return null;
}
