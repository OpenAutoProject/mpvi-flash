import assert from 'node:assert/strict';
import { test } from 'node:test';

import { AppState, initialState } from '../src/renderer/types';
import { renderView } from '../src/renderer/view';

const INFO: MpviInfo = {
  firmware: 'v0120',
  firmware_version: 120,
  hardware: '0121',
  hardware_version: 121,
  serial: '1234567890',
  part_number: '0000006220',
  rom: '003f008100',
  security_level: 0,
};

const IMAGE: MpviImage = {
  id: 'image-1',
  hardware_version: 121,
  firmware_version: 120,
  part_code: 6220,
  built: '2015-10-01T21:42:59',
  label: 'mpvi-fw',
  segments: [],
  total_size: 8,
};

function state(overrides: Partial<AppState> = {}): AppState {
  return { ...initialState(), ...overrides };
}

function ready(overrides: Partial<AppState> = {}): AppState {
  return state({
    connected: true,
    deviceState: 'running',
    info: INFO,
    image: { ...IMAGE, path: '/tmp/fw.bin' },
    ...overrides,
  });
}

test('a disconnected device shows the empty panel and disables flash', () => {
  const view = renderView(state());

  assert.equal(view.status.text, 'not connected');
  assert.match(view.device.text, /No device connected/);
  assert.equal(view.flash.disabled, true);
  assert.equal(view.connection.label, 'Connect');
});

test('a connected device shows its identity without the padding', () => {
  const view = renderView(ready());

  assert.equal(view.status.text, 'connected');
  assert.deepEqual(view.device.rows, [
    ['Firmware', 'v120'],
    ['Hardware', 'v121'],
    ['Serial', '1234567890'],
  ]);
  assert.deepEqual(view.image.rows, [
    ['Firmware', 'v120'],
    ['Hardware', 'v121'],
    ['Size', '8 B'],
  ]);
  assert.equal(view.image.name, 'fw.bin');
});

test('an unreadable version falls back to the raw device text', () => {
  const view = renderView(
    ready({ info: { ...INFO, firmware: 'garbled', firmware_version: null } }),
  );

  assert.deepEqual(view.device.rows[0], ['Firmware', 'garbled']);
});

test('a blocking warning is named and disables the flash button', () => {
  const view = renderView(
    ready({
      warnings: [
        { kind: 'hardware-mismatch', message: 'image is for v122', severity: 'blocking' },
      ],
      blocked: true,
    }),
  );

  assert.equal(view.warnings[0]?.className, 'blocking');
  assert.equal(view.flash.disabled, true);
});

test('a note keeps the flash button live', () => {
  const view = renderView(
    ready({
      warnings: [{ kind: 'same-version', message: 'a reflash', severity: 'note' }],
    }),
  );

  assert.equal(view.warnings[0]?.className, 'note');
  assert.equal(view.flash.disabled, false);
});

test('a silent device says so and cannot be flashed', () => {
  const view = renderView(ready({ deviceState: 'silent', info: null }));

  assert.equal(view.status.text, 'no response');
  assert.equal(view.device.lines[0]?.className, 'warn');
  assert.match(view.device.lines[0]?.text ?? '', /not answering/);
  assert.equal(view.flash.disabled, true);
});

test('flashing shows the bar and locks the connection button', () => {
  const view = renderView(
    ready({ flashing: true, percent: 40, stageMessage: 'Erasing OS1' }),
  );

  assert.equal(view.status.text, 'flashing');
  assert.equal(view.connection.disabled, true);
  assert.equal(view.flash.label, 'Flashing…');
  assert.equal(view.flash.progressHidden, false);
  assert.equal(view.flash.percent, 40);
  assert.equal(view.flash.stage, 'Erasing OS1');
});

test('the banner is derived from state, including its action', () => {
  assert.equal(renderView(state()).banner.visible, false);

  const view = renderView(
    ready({
      banner: { kind: 'bad', text: 'access denied', action: 'install-permissions' },
    }),
  );
  assert.equal(view.banner.visible, true);
  assert.equal(view.banner.className, 'banner bad');
  assert.equal(view.banner.action, 'install-permissions');
  assert.equal(view.banner.actionLabel, 'Install USB permissions');
  assert.equal(view.flashBanner.visible, false, 'the flash banner is its own channel');

  const done = renderView({
    ...state(),
    flashBanner: { kind: 'ok', text: 'Firmware flashed successfully (v0121).', action: null },
  });
  assert.equal(done.flashBanner.visible, true);
  assert.equal(done.flashBanner.className, 'banner ok');
  assert.equal(done.banner.visible, false, 'a flash result leaves the device banner alone');
});

test('a completed flash keeps the button disabled', () => {
  const view = renderView(
    ready({
      report: {
        ok: true,
        stage: 'done',
        reason: null,
        message: null,
        segment: null,
        level: 0,
        rom: null,
        info: INFO,
        discarded_bytes: 0,
        warnings: [],
      },
    }),
  );

  assert.equal(view.flash.disabled, true);
});
