import assert from 'node:assert/strict';
import { test } from 'node:test';

import { Session } from '../src/renderer/session';
import { AppState } from '../src/renderer/types';

const INFO: MpviInfo = {
  firmware: '0120',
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

const REPORT: MpviReport = {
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
};

interface FakeBridge extends MpviBridge {
  calls: { method: string; params: Record<string, unknown> }[];
  emitProgress: (event: MpviProgress) => void;
  emitExit: () => void;
}

type Handler = (
  method: string,
  params: Record<string, unknown>,
) => Promise<MpviReply>;

function ok(data: unknown): MpviReply {
  return { ok: true, data };
}

function fakeBridge(handler: Handler, platform = 'darwin'): FakeBridge {
  const calls: FakeBridge['calls'] = [];
  let progress: ((event: MpviProgress) => void) | null = null;
  let exit: (() => void) | null = null;

  return {
    platform,
    calls,
    call: async (method, params = {}) => {
      calls.push({ method, params });
      return handler(method, params);
    },
    pickImage: async () => null,
    installPermissions: async () => ({ ok: false, message: 'unused' }),
    fit: () => {},
    theme: {
      get: async () => ({ source: 'system', effective: 'light' }),
      set: async (source) => ({ source, effective: 'light' }),
      onChanged: () => () => {},
    },
    onProgress: (callback) => {
      progress = callback;
      return () => {
        progress = null;
      };
    },
    onExit: (callback) => {
      exit = callback;
      return () => {
        exit = null;
      };
    },
    emitProgress: (event) => progress?.(event),
    emitExit: () => exit?.(),
  };
}

function connected(
  handler: (method: string) => Promise<MpviReply>,
  platform = 'darwin',
): { bridge: FakeBridge; session: Session } {
  const bridge = fakeBridge(async (method) => {
    if (method === 'device.connect') return ok({ state: 'running', bootloader: false, info: INFO });
    return handler(method);
  }, platform);
  return { bridge, session: new Session(bridge, () => {}) };
}

test('connect adopts the identity and clears the banner', async () => {
  const bridge = fakeBridge(async (method) => {
    if (method === 'device.connect') return ok({ state: 'running', bootloader: false, info: INFO });
    return ok({});
  });
  const seen: AppState[] = [];
  const session = new Session(bridge, (state) => seen.push({ ...state }));

  await session.connect();

  assert.equal(session.state.connected, true);
  assert.deepEqual(session.state.info, INFO);
  assert.equal(session.state.busy, false);
  assert.equal(session.state.banner.kind, null);
  assert.equal(seen[0]?.busy, true, 'the button locks while connecting');
  assert.equal(seen.at(-1)?.busy, false);
  assert.deepEqual(bridge.calls.map((call) => call.method), ['device.connect']);
});

test('a permission refusal offers the udev rule', async () => {
  const bridge = fakeBridge(
    async () => ({
      ok: false,
      code: 'DeviceUnavailable',
      message: 'access denied — run with elevated permissions',
    }),
    'linux',
  );
  const session = new Session(bridge, () => {});

  await session.connect();

  assert.equal(session.state.connected, false);
  assert.equal(session.state.banner.kind, 'bad');
  assert.equal(session.state.banner.action, 'install-permissions');
});

test('choosing an image plans it and records a blocking mismatch', async () => {
  const { bridge, session } = connected(async (method) => {
    if (method === 'image.load') return ok(IMAGE);
    if (method === 'image.plan') {
      return ok({
        blocked: true,
        warnings: [
          { kind: 'hardware-mismatch', message: 'image is for v122', severity: 'blocking' },
        ],
      });
    }
    return ok({});
  });
  bridge.pickImage = async () => '/tmp/fw.bin';

  await session.connect();
  await session.chooseImage();

  assert.equal(session.state.image?.path, '/tmp/fw.bin');
  assert.equal(session.state.blocked, true);
  assert.equal(session.state.warnings[0]?.severity, 'blocking');
});

test('flash streams progress and keeps the report', async () => {
  let bridge: FakeBridge;
  bridge = fakeBridge(async (method) => {
    if (method === 'device.connect') return ok({ state: 'running', bootloader: false, info: INFO });
    if (method === 'image.load') return ok(IMAGE);
    if (method === 'image.plan') return ok({ blocked: false, warnings: [] });
    if (method === 'flash.start') {
      bridge.emitProgress({ percent: 40, stage: 'erase', message: 'Erasing OS1' });
      return ok(REPORT);
    }
    return ok({});
  });
  bridge.pickImage = async () => '/tmp/fw.bin';
  const session = new Session(bridge, () => {});

  await session.connect();
  await session.chooseImage();
  await session.flash();

  assert.equal(session.state.report?.ok, true);
  assert.equal(session.state.percent, 40);
  assert.equal(session.state.flashing, false);
  assert.equal(session.state.flashBanner.kind, 'ok');
  assert.match(session.state.flashBanner.text, /Firmware flashed successfully/);
  assert.equal(session.state.banner.kind, null, 'the device banner is not the flash result');
  assert.ok(
    bridge.calls.some((call) => call.method === 'image.plan'),
    'a successful flash re-plans the identity',
  );
});

test('a refused flash puts the reason in the banner', async () => {
  const { bridge, session } = connected(async (method) => {
    if (method === 'image.load') return ok(IMAGE);
    if (method === 'image.plan') return ok({ blocked: false, warnings: [] });
    if (method === 'flash.start') {
      return ok({ ...REPORT, ok: false, stage: 'program', reason: 'no-ack', message: 'No ack.' });
    }
    return ok({});
  });
  bridge.pickImage = async () => '/tmp/fw.bin';

  await session.connect();
  await session.chooseImage();
  await session.flash();

  assert.equal(session.state.flashing, false);
  assert.equal(session.state.flashBanner.kind, 'bad');
  assert.equal(session.state.flashBanner.text, 'No ack.');
});

test('a failed close still disconnects and says why', async () => {
  const { session } = connected(async (method) => {
    if (method === 'device.close') {
      return { ok: false, code: 'DeviceUnavailable', message: 'gone' };
    }
    return ok({});
  });

  await session.connect();
  await session.disconnect();

  assert.equal(session.state.connected, false);
  assert.equal(session.state.banner.kind, 'bad');
  assert.match(session.state.banner.text, /gone/);
});

test('a service exit clears the device and reports it', () => {
  const bridge = fakeBridge(async () => ok({}));
  const session = new Session(bridge, () => {});
  session.state.connected = true;

  bridge.emitExit();

  assert.equal(session.state.connected, false);
  assert.equal(session.state.info, null);
  assert.equal(session.state.banner.kind, 'bad');
  assert.match(session.state.banner.text, /service stopped/);
});
