import assert from 'node:assert/strict';
import { test } from 'node:test';

import { buildFields, sizeOptions, toChange } from '../src/renderer/stream-options.js';

const values = (options) => options.map(({ value }) => value);

test('sizes keep the aspect ratio, stay even, and never exceed the monitor', () => {
  assert.deepEqual(values(sizeOptions({ width: 1920, height: 1080 })), [
    '1920x1080',
    '1280x720',
    '854x480',
  ]);
  for (const { value } of sizeOptions({ width: 3440, height: 1440 }).slice(1)) {
    const [width, height] = value.split('x').map(Number);
    assert.equal(width % 2, 0);
    assert.ok(Math.abs(width / height - 3440 / 1440) < 0.01);
  }
});

test('every current value is selectable even if it is not in the lists', () => {
  const state = {
    monitor: 'gone', width: 1000, height: 562, fps: 50, bitrate: 3_500_000,
    codec: 'h264', systemAudio: 'unplugged', mic: 'off',
  };
  const fields = buildFields(state, [], { outputs: [], inputs: [] });
  for (const { value, options } of Object.values(fields)) {
    assert.ok(values(options).includes(value));
  }
});

test('changes are converted to set-config fields', () => {
  assert.deepEqual(toChange('size', '1280x720'), { width: 1280, height: 720 });
  assert.deepEqual(toChange('bitrate', '5000000'), { bitrate: 5_000_000 });
  assert.deepEqual(toChange('mic', 'off'), { mic: 'off' });
});
