'use strict';

const { shimBase } = require('./clients.cjs');
const template = require('../pi/models.example.json');

function renderModels({ modelId, baseUrl, contextWindow }) {
  shimBase(baseUrl);
  const models = structuredClone(template);
  const provider = models.providers.builder;
  provider.baseUrl = baseUrl;
  const model = provider.models[0];
  model.id = modelId;
  if (contextWindow !== undefined) {
    if (!Number.isSafeInteger(contextWindow) || contextWindow < 8192) {
      throw new RangeError('contextWindow must be a safe integer >= 8192');
    }
    model.contextWindow = contextWindow;
  }
  return models;
}

function piArgs(modelId) {
  return ['--mode', 'rpc', '--provider', 'builder', '--model', modelId, '--offline', '--no-session',
    '--no-approve', '--no-context-files', '--no-extensions', '--no-skills', '--no-prompt-templates',
    '--no-themes', '--tools', 'read,edit,write'];
}

async function* events(output) {
  let pending = '';
  output.setEncoding('utf8');
  for await (const chunk of output) {
    const lines = (pending + chunk).split('\n');
    pending = lines.pop();
    for (const line of lines) {
      if (line.length > 8_000_000) throw Error('pi event exceeds its limit');
      if (line.trim()) yield JSON.parse(line);
    }
    if (pending.length > 8_000_000) throw Error('pi event exceeds its limit');
  }
}

const transient = message => Object.assign(Error(message), { code: 'TRANSIENT' });

function createPiClient({ open, setModels, kill }) {
  let modelId;
  return {
    kill,
    async configure(spec) {
      await setModels(renderModels(spec), spec);
      modelId = spec.modelId;
    },
    async prompt(message, options) {
      const { signal } = options;
      signal.throwIfAborted();
      let retries = 0, completions = 0, emptyStop = false, result, error;
      const onChatResponse = headers => {
        if (headers['x-local-builder-completions'] === '1') completions++;
        if (headers['x-local-builder-empty-stop'] === '1') emptyStop = true;
        const count = headers['x-local-builder-retries'];
        if (/^[0-2]$/.test(count)) retries += Number(count);
      };
      const { input, output, close } = await Promise.resolve()
        .then(() => open({ ...options, args: piArgs(modelId), onChatResponse }))
        .catch(failure => { throw Object.assign(failure, { retries, completions }); });
      const send = command => input.write(JSON.stringify(command) + '\n');
      const abort = () => output.destroy(transient('pi request was cut'));
      const onInputError = () => output.destroy(transient('pi connection was cut'));
      input.on('error', onInputError);
      signal.addEventListener('abort', abort, { once: true });
      try {
        signal.throwIfAborted();
        send({ id: 'retry', type: 'set_auto_retry', enabled: false });
        let edited = false, accepted = false, failure;
        for await (const event of events(output)) {
          if (event.type === 'response' && ['retry', 'compact', 'step'].includes(event.id)) {
            if (!event.success) throw Error('pi RPC command refused');
            if (event.id === 'retry') send({ id: 'compact', type: 'set_auto_compaction', enabled: false });
            else if (event.id === 'compact') send({ id: 'step', type: 'prompt', message });
            else accepted = true;
          }
          if (event.type === 'tool_execution_end' && !event.isError && ['edit', 'write'].includes(event.toolName)) {
            edited = true;
          }
          if (event.type === 'agent_end') {
            failure = event.messages?.findLast(item => item.role === 'assistant');
          }
          if (event.type !== 'agent_settled' || !accepted) continue;
          if (failure?.stopReason === 'aborted') throw transient('pi request was cut');
          if (failure?.stopReason === 'error') {
            const detail = failure.errorMessage ?? '';
            if (/\b409\b/.test(detail)) throw Object.assign(Error('held model changed'), { status: 409 });
            if (emptyStop || /empty_stop/i.test(detail)) {
              throw Object.assign(transient('pi provider returned an empty completion (empty_stop)'), { emptyStop: true });
            }
            if (/\b(429|502|503|504|ECONNRESET|ECONNREFUSED|EPIPE)\b|cut|fetch failed|socket hang up|connection|timed out/i.test(detail)) {
              throw transient('pi provider unavailable');
            }
            throw Error('pi provider refused the step');
          }
          result = { edited };
          break;
        }
        if (!result) throw transient('pi stream ended before settling');
      } catch (failure) {
        error = failure;
      } finally {
        signal.removeEventListener('abort', abort);
        try {
          await close(options);
        } catch (failure) {
          error ??= failure;
        }
        input.removeListener('error', onInputError);
      }
      if (error) throw Object.assign(error, { retries, completions });
      return { ...result, retries, completions };
    },
  };
}

module.exports = { createPiClient, piArgs, renderModels };
