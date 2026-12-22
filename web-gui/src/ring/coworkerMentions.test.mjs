// Node --test unit tests for @mention filtering, cursor query parsing, and @Dive routing.
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  buildCoworkerRoster,
  extractMentionQuery,
  filterMentionRoster,
  parseDiveMentionTask,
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

test('parseDiveMentionTask routes @Dive prompts to Dive instead of Ring chat', () => {
  assert.equal(parseDiveMentionTask('@Dive open file manager'), 'open file manager');
  assert.equal(parseDiveMentionTask('ask @dive to click OK'), 'click OK');
  assert.equal(parseDiveMentionTask('@Dive'), '');
  assert.equal(parseDiveMentionTask('ask @Analyst to write a story'), null);
  assert.equal(parseDiveMentionTask('what is this dive in the maos'), null);
});
