import { useEffect, useState, useSyncExternalStore } from "react";
import { fetchInstalledModels } from "../../shared/api";
import { readLoopAdapter, type LoopAdapter } from "../../shared/loop-adapter";

// The composer's Deep Loop switch (Looped Depth). It is offered only for a chat whose active model advertises a loop adapter, starts at Off (depth 1),
// and a change applies to that chat only, for this session, like the Tools sheet (chat-tools.ts). What the switch shows is what the next turn sends:
// a chat whose composer shows the switch sends `loop_depth` (1 for Off, so the engine's own default never switches loops on behind an Off switch);
// a chat without the switch sends no depth at all.

const chosen = new Map<string, number>();
/** Chats whose composer shows the switch right now, with the adapter it was drawn for. */
const offered = new Map<string, LoopAdapter>();
const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
const emit = () => { for (const fn of listeners) fn(); };

const clamp = (depth: number, adapter: LoopAdapter) => Math.min(Math.max(Math.trunc(depth), 1), adapter.maxDepth);

/** What the person set the switch to in this chat, or undefined when they left it. */
export const chosenLoopDepth = (chatId: string): number | undefined => chosen.get(chatId);

export function chooseLoopDepth(chatId: string, depth: number): void {
  chosen.set(chatId, depth);
  emit();
}

/** Tests: forget every chat's choice and every offered switch. */
export function resetLoopDepths(): void {
  chosen.clear();
  offered.clear();
  emit();
}

/** The depth the next turn of this chat asks for: undefined when its composer shows no switch, else the chosen depth (Off is 1), within the adapter's range. */
export function loopDepthForTurn(chatId: string): number | undefined {
  const adapter = offered.get(chatId);
  return adapter ? clamp(chosen.get(chatId) ?? 1, adapter) : undefined;
}

/** The loop adapter of one named model from the models list the page already reads, or null (no model, still loading, failed, or the model has none). */
export function useLoopAdapter(model: string | null): LoopAdapter | null {
  const [state, setState] = useState<{ model: string; adapter: LoopAdapter | null } | null>(null);
  useEffect(() => {
    if (!model) return;
    let live = true;
    fetchInstalledModels()
      .then((rows) => { if (live) setState({ model, adapter: readLoopAdapter(rows.find((r) => r.name === model)?.loopAdapter) }); })
      .catch(() => { if (live) setState({ model, adapter: null }); });
    return () => { live = false; };
  }, [model]);
  return model && state?.model === model ? state.adapter : null;
}

/** The switch's state for one chat. Registers the chat as showing the switch while an adapter is given. */
export function useLoopDepth(chatId: string, adapter: LoopAdapter | null): { depth: number; choose: (depth: number) => void } {
  const choice = useSyncExternalStore(subscribe, () => chosen.get(chatId), () => chosen.get(chatId));
  useEffect(() => {
    if (!adapter) return;
    offered.set(chatId, adapter);
    return () => { if (offered.get(chatId) === adapter) offered.delete(chatId); };
  }, [chatId, adapter]);
  return { depth: adapter ? clamp(choice ?? 1, adapter) : 1, choose: (depth) => chooseLoopDepth(chatId, depth) };
}
