'use strict';
// noevia#4176: how the Diary rules read a provider row. A host-side projection that decides nothing the port refuses by itself: it
// only widens what provider-egress.cjs is TOLD about a row (`external: true`) for a Diary turn, so the port's own rules
// (egressRefusal, stripPrivateToolboxes, evaluateToolCall) apply. It lives beside provider-egress.cjs, not in it, because that
// module's export list is pinned as "no JS rule remains" (core/tests/server/provider-egress-differential.test.cjs). To be retired
// when dav-parse.lock next bumps and the port takes the Diary view itself (tracked: sbstndalton/noevia#4216). Only chat.cjs may
// require it: provider-egress.cjs and anything under the port must not (core/server/provider-egress-4176.test.cjs pins both).

/** Whether the row is one the owner's Inference machine builds (chat-machines.cjs `provider()`): a `machine` object with an
 *  id of its own (not one inherited), on the row `machine:<that id>`. A stored row cannot carry the field, and an empty or
 *  mismatched one does not count. */
function isInferenceMachineRow(provider) {
  const m = provider?.machine;
  return !!m && typeof m === 'object' && !Array.isArray(m) && Object.hasOwn(m, 'id') && typeof m.id === 'string' && m.id !== '' && provider.id === `machine:${m.id}`;
}

/** The row as the Diary rules read it: external unless it is the built-in local router (`defaultProviderId`) or one of the
 *  owner's Inference machines. Every other row is external for the Diary, whatever its address: a loopback address says where
 *  the first hop is, not where the text ends up (a proxy, a tunnel, a cloud-offloaded model behind it). A local server that
 *  should serve the Diary is added as an Inference machine. Pass its result, not the row, to `egressRefusal`,
 *  `stripPrivateToolboxes` and `evaluateToolCall`. */
function diaryView(provider, defaultProviderId) {
  if (!provider || provider.external === true) return provider;
  if (defaultProviderId && provider.id === defaultProviderId) return provider;
  if (isInferenceMachineRow(provider)) return provider;
  return { ...provider, external: true };
}

module.exports = { diaryView };
