// #1761: since noevia-core #1758 a chat model that llama.cpp put to sleep after its idle time
// (#1747) reports `loaded: true` with `status: 'sleeping'`: it is still available (the next request
// wakes it in a few seconds) but its weights are no longer in memory. Every place that says
// "Loaded" asks here, so a sleeping model never reads as loaded.
export const isSleeping = (m: { status?: string } | null | undefined): boolean => m?.status === 'sleeping';
/** File and settings are here, but the engine hasn't read its list since: it can't be loaded or chosen yet, only removed. */
export const isPending = (m: { status?: string; pendingReload?: boolean } | null | undefined): boolean => m?.pendingReload === true || m?.status === 'pending-reload';
/** Loaded and holding its weights now. */
export const isResident = (m: { loaded?: boolean; status?: string } | null | undefined): boolean => !!m?.loaded && !isSleeping(m);
