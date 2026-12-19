import assert from 'node:assert/strict';
import test from 'node:test';
import { PAD_POINTS } from '../vendor/visi/core/pad.ts';
import {
  AUTONOMOUS_MAX_DELAY_MS,
  AUTONOMOUS_MIN_DELAY_MS,
  fastSwipeReactionCue,
  hoverReactionCue,
  pickAutonomousCue,
  pokeReactionCue,
  recordPokeTimestamps,
} from './visiLife.ts';

test('recordPokeTimestamps keeps only pokes within the rolling window', () => {
  const t0 = 10_000;
  let hist = recordPokeTimestamps([], t0);
  hist = recordPokeTimestamps(hist, t0 + 500);
  hist = recordPokeTimestamps(hist, t0 + 3000);
  assert.deepEqual(hist, [t0 + 3000]);
});

test('pokeReactionCue escalates happy -> startled -> angry -> disdainful', () => {
  assert.equal(pokeReactionCue(1).feeling, 'delighted');
  assert.equal(pokeReactionCue(2).feeling, 'startled');
  assert.equal(pokeReactionCue(3).feeling, 'angry');
  assert.equal(pokeReactionCue(4).feeling, 'angry');
  assert.equal(pokeReactionCue(5).feeling, 'disdainful');
  assert.equal(pokeReactionCue(3, true).feeling, 'warm');
});

test('hoverReactionCue and fastSwipeReactionCue honor cooldowns and thresholds', () => {
  const first = hoverReactionCue(5000, 0, 0);
  assert.equal(first?.feeling, 'curious');
  assert.equal(hoverReactionCue(5500, 5000, 1), null);
  assert.equal(hoverReactionCue(8000, 5000, 1)?.feeling, 'warm');

  assert.equal(fastSwipeReactionCue(400, 5000, 0), null);
  assert.equal(fastSwipeReactionCue(1200, 5000, 0)?.feeling, 'startled');
  assert.equal(fastSwipeReactionCue(1200, 6000, 5000), null);
  assert.equal(fastSwipeReactionCue(1200, 9000, 0, true), null);
});

test('pickAutonomousCue picks valid distinct feelings inside bounded delay', () => {
  const seq = [0.0, 0.5, 0.99, 0.25, 0.72, 0.1];
  let idx = 0;
  const rng = () => seq[idx++ % seq.length];
  for (let i = 0; i < 12; i++) {
    const cue = pickAutonomousCue('calm', rng);
    assert.ok(cue.feeling in PAD_POINTS);
    assert.notEqual(cue.feeling, 'calm');
    assert.ok(cue.nextDelayMs >= AUTONOMOUS_MIN_DELAY_MS);
    assert.ok(cue.nextDelayMs <= AUTONOMOUS_MAX_DELAY_MS);
  }
  const feisty = pickAutonomousCue('angry', () => 0.01);
  assert.notEqual(feisty.feeling, 'angry');
});
