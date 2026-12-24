// Node --test unit tests for @mention filtering, cursor query parsing, and @Dive routing.
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  buildCoworkerRoster,
  extractMentionQuery,
  filterMentionRoster,
  parseDiveMentionTask,
  isCoderModelId,
  findPreferredChatModelId,
} from './coworkerHelpers.ts';

test('extractMentionQuery finds active token and ignores email addresses', () => {
  assert.deepEqual(extractMentionQuery('@'), { query: '', startIdx: 0 });
  assert.deepEqual(extractMentionQuery('ask @An'), { query: 'An', startIdx: 4 });
  assert.deepEqual(extractMentionQuery('hello @doc-w'), { query: 'doc-w', startIdx: 6 });
  assert.equal(extractMentionQuery('email alice@plant.local'), null);
  assert.equal(extractMentionQuery('hello world'), null);
});

test('filterMentionRoster ranks prefix matches ahead of substring matches', () => {
  const roster = buildCoworkerRoster(
    [
      { id: 'analyst', name: 'Analyst', description: 'Analyses data' },
      { id: 'doc-writer', name: 'Doc Writer', description: 'Writes memos' },
      { id: 'engineer', name: 'Specialist', description: 'Checks files' },
    ],
    null,
  );
  assert.equal(filterMentionRoster(roster, '').length, roster.length);
  assert.deepEqual(
    filterMentionRoster(roster, 'an').map((c) => c.id),
    ['analyst'],
  );
  assert.deepEqual(
    filterMentionRoster(roster, 'd').map((c) => c.id),
    ['doc-writer', 'dive', 'lead'],
  );
});

test('isCoderModelId flags coder-tuned model ids case-insensitively', () => {
  assert.equal(isCoderModelId('qwen2.5-coder-7b'), true);
  assert.equal(isCoderModelId('Qwen2.5-Coder-7B-Instruct'), true);
  assert.equal(isCoderModelId('codestral-22b'), true);
  assert.equal(isCoderModelId('starcoder2-15b'), true);
  assert.equal(isCoderModelId('deepseek-coder-6.7b'), true);
  assert.equal(isCoderModelId('codegemma-7b'), true);
  assert.equal(isCoderModelId('qwen2.5-7b-instruct'), false);
  assert.equal(isCoderModelId('gemma-4-26b'), false);
  assert.equal(isCoderModelId('llama-3.1-8b-chat'), false);
  assert.equal(isCoderModelId(null), false);
  assert.equal(isCoderModelId(undefined), false);
  assert.equal(isCoderModelId(''), false);
  assert.equal(isCoderModelId('   '), false);
});

test('findPreferredChatModelId prefers a non-coder reasoning/instruct model', () => {
  const models = [
    { id: 'qwen2.5-coder-7b', role: 'code' },
    { id: 'qwen2.5-7b-instruct', role: 'reasoning' },
  ];
  assert.equal(findPreferredChatModelId(models), 'qwen2.5-7b-instruct');

  // Reasoning role wins over a plain instruct id listed earlier.
  assert.equal(
    findPreferredChatModelId([
      { id: 'llama-3.1-8b-chat' },
      { id: 'gemma-4-26b', role: 'reasoning' },
    ]),
    'gemma-4-26b',
  );

  // Instruct/chat id wins when no role is declared.
  assert.equal(
    findPreferredChatModelId([
      { id: 'codestral-22b' },
      { id: 'mistral-7b-instruct' },
    ]),
    'mistral-7b-instruct',
  );

  // Falls back to any non-coder, non-vision model.
  assert.equal(
    findPreferredChatModelId([
      { id: 'qwen2.5-coder-7b', role: 'code' },
      { id: 'phi-3-mini', role: 'reasoning' },
    ]),
    'phi-3-mini',
  );

  // No suitable chat model: only coder / vision models available.
  assert.equal(findPreferredChatModelId([{ id: 'qwen2.5-coder-7b', role: 'code' }]), null);
  assert.equal(findPreferredChatModelId([{ id: 'llava-7b', role: 'vision' }]), null);
  assert.equal(findPreferredChatModelId([]), null);
});

test('parseDiveMentionTask routes @Dive prompts to Dive instead of Ring chat', () => {
  assert.equal(parseDiveMentionTask('@Dive open file manager'), 'open file manager');
  assert.equal(parseDiveMentionTask('ask @dive to click OK'), 'click OK');
  assert.equal(parseDiveMentionTask('@Dive'), '');
  assert.equal(parseDiveMentionTask('ask @Analyst to write a story'), null);
  assert.equal(parseDiveMentionTask('what is this dive in the maos'), null);
});
