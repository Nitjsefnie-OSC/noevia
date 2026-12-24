'use strict';
// Opt-in prompt-prefix stability helpers for llama.cpp KV/prompt-cache reuse.
// Both flags default OFF (strictly === '1' to enable); when OFF, callers keep
// byte-for-byte existing behaviour.

const DYNAMIC_CONTEXT_LEAD =
  'Turn-specific context (apply with the same priority as system instructions for this message):';

function flagOn(name, env = process.env) {
  return env?.[name] === '1';
}

function stableSystemPrefixEnabled(env = process.env) {
  return flagOn('NOEVIA_STABLE_SYSTEM_PREFIX', env);
}

function stableToolSchemaEnabled(env = process.env) {
  return flagOn('NOEVIA_STABLE_TOOL_SCHEMA', env);
}

function compareCodeUnits(a, b) {
  const sa = String(a ?? '');
  const sb = String(b ?? '');
  return sa < sb ? -1 : sa > sb ? 1 : 0;
}

function isPlainObject(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

/**
 * Recursively clone plain objects with deterministic key order (ECMA-262
 * OrdinaryOwnPropertyKeys: canonical uint32 array-index keys first in numeric
 * order, then remaining keys sorted by UTF-16 code units).
 * Preserves `"__proto__"`, `"constructor"`, and `"prototype"` as own
 * enumerable data properties without mutating prototypes.
 */
function canonicalizeValue(value, seen = new WeakSet()) {
  const isArray = Array.isArray(value);
  if (!isArray && !isPlainObject(value)) return value;
  if (seen.has(value)) throw new TypeError('Circular reference in tool schema');
  seen.add(value);
  if (isArray) {
    const items = value.map((item) => (item === undefined ? null : canonicalizeValue(item, seen)));
    seen.delete(value);
    return items;
  }
  const out = {};
  const keys = Object.keys(value).sort(compareCodeUnits);
  for (const key of keys) {
    const v = value[key];
    if (v === undefined) continue;
    Object.defineProperty(out, key, {
      value: canonicalizeValue(v, seen),
      enumerable: true,
      writable: true,
      configurable: true,
    });
  }
  seen.delete(value);
  return out;
}

/** Deterministic compact JSON serialization with recursively sorted object keys. */
function canonicalJsonString(value) {
  return JSON.stringify(canonicalizeValue(value));
}

/**
 * Return a new tools array sorted deterministically by `function.name`
 * (tie-breaking on canonical JSON string), with every nested object's keys
 * sorted for stable serialization across rounds and turns.
 */
function stabilizeTools(tools) {
  if (!Array.isArray(tools) || tools.length === 0) return [];
  return tools
    .map((tool) => {
      const canonical = canonicalizeValue(tool);
      return {
        tool: canonical,
        name: String(canonical?.function?.name ?? ''),
        json: JSON.stringify(canonical),
      };
    })
    .sort((a, b) => compareCodeUnits(a.name, b.name) || compareCodeUnits(a.json, b.json))
    .map((entry) => entry.tool);
}

/**
 * Build the `tools` / `tool_choice` fields for one model round.
 *
 * When `stable` is false, matches legacy behaviour: drops `tools` on `finalPass`.
 * When `stable` is true, keeps the canonicalized `tools` array on every round
 * including `finalPass` and sets `tool_choice: 'none'` on `finalPass` so the
 * prompt prefix stays intact (the caller still refuses any tool call emitted
 * during `finalPass`).
 */
function roundToolFields({
  activeTools,
  templateToolsOff = false,
  finalPass = false,
  forceChoice = null,
  stable = false,
} = {}) {
  if (templateToolsOff || !Array.isArray(activeTools) || activeTools.length === 0) {
    return { outgoingTools: [], fields: {} };
  }
  const outgoing = stable ? stabilizeTools(activeTools) : activeTools;
  if (finalPass) {
    return stable
      ? { outgoingTools: outgoing, fields: { tools: outgoing, tool_choice: 'none' } }
      : { outgoingTools: [], fields: {} };
  }
  const fields = { tools: outgoing };
  if (forceChoice && typeof forceChoice === 'object' && forceChoice.tool_choice !== undefined) {
    fields.tool_choice = forceChoice.tool_choice;
  }
  return { outgoingTools: outgoing, fields };
}

/**
 * Insert per-turn dynamic system parts immediately before the latest user
 * message text (matching the existing `chatAttachments` placement in chat.cjs),
 * keeping the leading system message and prior conversation byte-identical.
 *
 * Returns `{ messages, attached }`. When there is no trailing `role: 'user'`
 * message (e.g. compaction-only calls), returns `attached: false` so callers
 * can fall back to keeping the parts in the system message without dropping any
 * notice or safety context.
 */
function attachDynamicContext(messages, parts, userMessage = '') {
  const clean = (Array.isArray(parts) ? parts : []).filter((p) => typeof p === 'string' && p.length > 0);
  if (!clean.length) return { messages, attached: false };
  if (!Array.isArray(messages) || messages.length === 0) return { messages, attached: false };
  const last = messages[messages.length - 1];
  if (!last || last.role !== 'user') return { messages, attached: false };

  const block = `${DYNAMIC_CONTEXT_LEAD}\n\n${clean.join('\n\n')}`;
  if (typeof last.content === 'string') {
    let at = 0;
    if (typeof userMessage === 'string' && userMessage) {
      if (last.content.endsWith(userMessage)) {
        at = last.content.length - userMessage.length;
      } else {
        const trimmed = userMessage.trim();
        const trimmedContent = last.content.trimEnd();
        if (trimmed && trimmedContent.endsWith(trimmed)) {
          at = trimmedContent.length - trimmed.length;
        }
      }
    }
    const content = `${last.content.slice(0, at)}${block}\n\n${last.content.slice(at)}`;
    return {
      messages: [...messages.slice(0, -1), { ...last, content }],
      attached: true,
    };
  }
  if (Array.isArray(last.content)) {
    return {
      messages: [...messages.slice(0, -1), { ...last, content: [{ type: 'text', text: block }, ...last.content] }],
      attached: true,
    };
  }
  return { messages, attached: false };
}

/**
 * Remove a previously injected dynamic block from system or user messages
 * (used when an auto-loaded skill or route note is rescinded before sending).
 *
 * Keeps `DYNAMIC_CONTEXT_LEAD` intact whenever another dynamic block remains
 * in that section, and drops multimodal text parts that become empty after
 * stripping. Passing `opts.userMessage` lets solo-vs-grouped detection remain
 * exact even for multi-paragraph user messages.
 */
function stripDynamicPart(messages, block, { userMessage } = {}) {
  if (!block || !Array.isArray(messages)) return messages;
  const leadPrefix = `${DYNAMIC_CONTEXT_LEAD}\n\n`;
  const hasUserMessage = typeof userMessage === 'string' && userMessage.length > 0;
  const removeFromString = (text, isArrayPart = false) => {
    const targetWithLead = `${leadPrefix}${block}\n\n`;
    const idx = text.indexOf(targetWithLead);
    if (idx !== -1) {
      const after = text.slice(idx + targetWithLead.length);
      const isSolo = isArrayPart
        ? after === '' || after.startsWith(leadPrefix)
        : hasUserMessage
          ? after.trim() === userMessage.trim() || after === '' || after.startsWith(leadPrefix)
          : !after.includes('\n\n') || after.startsWith(leadPrefix);
      return isSolo
        ? text.slice(0, idx) + after
        : text.slice(0, idx + leadPrefix.length) + after;
    }
    const soloAtEnd = `${leadPrefix}${block}`;
    if (text.endsWith(soloAtEnd)) return text.slice(0, -soloAtEnd.length);
    if (text.includes(`\n\n${block}`)) return text.replace(`\n\n${block}`, '');
    if (text.includes(`${block}\n\n`)) return text.replace(`${block}\n\n`, '');
    return text.replace(block, '');
  };
  let changed = false;
  const out = messages.map((m) => {
    if (!m || (m.role !== 'system' && m.role !== 'user')) return m;
    if (typeof m.content === 'string' && m.content.includes(block)) {
      changed = true;
      return { ...m, content: removeFromString(m.content, false) };
    }
    if (Array.isArray(m.content)) {
      let partChanged = false;
      const parts = [];
      for (const p of m.content) {
        if (p && p.type === 'text' && typeof p.text === 'string' && p.text.includes(block)) {
          partChanged = true;
          const nextText = removeFromString(p.text, true);
          if (nextText !== '') parts.push({ ...p, text: nextText });
        } else {
          parts.push(p);
        }
      }
      if (partChanged) {
        changed = true;
        return { ...m, content: parts };
      }
    }
    return m;
  });
  return changed ? out : messages;
}

/**
 * `edit` applied to a message's text, whether its content is a string or a list of parts (a turn with
 * attachments, #4425). Other parts and other shapes are returned as they are.
 */
function mapMessageText(message, edit) {
  if (typeof message?.content === 'string') return { ...message, content: edit(message.content) };
  if (!Array.isArray(message?.content)) return message;
  return {
    ...message,
    content: message.content.map((part) => (part?.type === 'text' && typeof part.text === 'string'
      ? { ...part, text: edit(part.text) } : part)),
  };
}

/** Deterministically sort skill index entries by `file` without mutating input. */
function stableSortSkills(skills) {
  if (!Array.isArray(skills)) return [];
  return [...skills].sort((a, b) => compareCodeUnits(a?.file, b?.file) || compareCodeUnits(a?.name, b?.name));
}

/** Deterministically sort Code tasks by `updatedAt` desc with stable tie-breakers. */
function sortTasksDeterministic(tasks) {
  if (!Array.isArray(tasks)) return [];
  return [...tasks].sort((a, b) => {
    const ta = Number(a?.updatedAt) || 0;
    const tb = Number(b?.updatedAt) || 0;
    if (tb !== ta) return tb - ta;
    return (
      compareCodeUnits(a?.id, b?.id) ||
      compareCodeUnits(a?.branch, b?.branch) ||
      compareCodeUnits(a?.task, b?.task) ||
      compareCodeUnits(a?.status, b?.status)
    );
  });
}

module.exports = {
  DYNAMIC_CONTEXT_LEAD,
  stableSystemPrefixEnabled,
  stableToolSchemaEnabled,
  canonicalizeValue,
  canonicalJsonString,
  stabilizeTools,
  roundToolFields,
  attachDynamicContext,
  stripDynamicPart,
  mapMessageText,
  stableSortSkills,
  sortTasksDeterministic,
};
