import type { Machine, MachinesView } from '../../shared/machines-api';

/** The machines that run models: the ones the server marks as the inference host, else any that serves a service. */
export const engineMachines = (view: MachinesView | null): Machine[] =>
  view ? view.machines.filter((m) => m.engineHost || m.kind === 'engine' || m.services.length > 0) : [];

export const machineName = (m: Machine): string => m.name ?? m.hostname ?? m.id;
