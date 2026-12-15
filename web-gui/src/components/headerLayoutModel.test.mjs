import test from 'node:test';
import assert from 'node:assert/strict';

import {
  NOTCH_CLEARANCE_ZONE_HEIGHT,
  NOTCH_CLEARANCE_ZONE_WIDTH,
  centeredNotchZone,
  headerSearchPlacement,
  rectIntersectionArea,
  resolveNotchClearancePayload,
} from './headerLayoutModel.ts';

test('headerSearchPlacement returns full centered chip when compactSearch is false', () => {
  const res = headerSearchPlacement(false);
  assert.deepEqual(res, {
    compact: false,
    align: 'center',
    className: 'quick-switcher-chip',
    title: 'Switch or search (Ctrl+K)',
    ariaLabel: 'Quick switcher (Ctrl+K)',
    showText: true,
  });
});

test('headerSearchPlacement collapses to right-aligned compact icon when compactSearch is true', () => {
  const res = headerSearchPlacement(true);
  assert.deepEqual(res, {
    compact: true,
    align: 'right',
    className: 'quick-switcher-chip is-compact',
    title: 'Search  Ctrl+K',
    ariaLabel: 'Search  Ctrl+K',
    showText: false,
  });
});

test('centeredNotchZone and rectIntersectionArea enforce zero overlap for right-cleared compact button', () => {
  assert.equal(NOTCH_CLEARANCE_ZONE_WIDTH, 360);
  assert.equal(NOTCH_CLEARANCE_ZONE_HEIGHT, 48);

  // 1280px window: centered notch occupies [460, 820, 0, 48]
  const zone1280 = centeredNotchZone(1280);
  assert.deepEqual(zone1280, { left: 460, top: 0, right: 820, bottom: 48 });

  // Compact icon placed right-of-center (>= 820) has 0 overlap
  const clearedBtn1280 = { left: 860, top: 6, right: 888, bottom: 34 };
  assert.equal(rectIntersectionArea(clearedBtn1280, zone1280), 0);

  // Uncleared centered search bar intersects cleanly (> 0)
  const centeredBar1280 = { left: 540, top: 4, right: 740, bottom: 36 };
  assert.ok(rectIntersectionArea(centeredBar1280, zone1280) > 0);

  // 1618px window: centered notch occupies [629, 989, 0, 48]
  const zone1618 = centeredNotchZone(1618);
  assert.deepEqual(zone1618, { left: 629, top: 0, right: 989, bottom: 48 });
  const clearedBtn1618 = { left: 1120, top: 6, right: 1148, bottom: 34 };
  assert.equal(rectIntersectionArea(clearedBtn1618, zone1618), 0);
});

test('resolveNotchClearancePayload accepts boolean or structured object payloads', () => {
  assert.equal(resolveNotchClearancePayload(true), true);
  assert.equal(resolveNotchClearancePayload(false), false);
  assert.equal(resolveNotchClearancePayload({ compactSearch: true }), true);
  assert.equal(resolveNotchClearancePayload({ compact_search: false }), false);
  assert.equal(resolveNotchClearancePayload({}), null);
  assert.equal(resolveNotchClearancePayload(null), null);
});
