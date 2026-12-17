import assert from 'node:assert/strict';
import { test } from 'node:test';

import { basename, formatBytes, successText } from '../src/renderer/format';

test('a path reports only its file name', () => {
  assert.equal(basename('/tmp/fw.bin'), 'fw.bin');
  assert.equal(basename('C:\\images\\fw.bin'), 'fw.bin');
  assert.equal(basename('fw.bin'), 'fw.bin');
});

test('a byte count keeps its unit', () => {
  assert.match(formatBytes(8), /^8 B$/);
});

test('success text names the parsed version, not the raw string', () => {
  const report: MpviReport = {
    ok: true,
    stage: 'done',
    reason: null,
    message: null,
    segment: null,
    level: 0,
    rom: null,
    info: {
      firmware: 'v0121',
      firmware_version: 121,
      hardware: '0121',
      hardware_version: 121,
      serial: '',
      part_number: '',
      rom: '',
      security_level: 0,
    },
    discarded_bytes: 0,
    warnings: [],
  };

  assert.match(successText(report), /v121/);
  assert.doesNotMatch(successText(report), /v0121/);
});
