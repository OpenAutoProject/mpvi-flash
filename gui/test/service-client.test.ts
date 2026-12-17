import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';

import { ServiceClient, ServiceError } from '../src/service-client';

// A stand-in for `mpvi-flash service`: echoes, emits one progress line, and
// reports one error, so line routing and error mapping are exercised.
const FAKE_SERVICE = `
const readline = require('node:readline');
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const request = JSON.parse(line);
  const send = (payload) =>
    process.stdout.write(JSON.stringify({ id: request.id, ...payload }) + '\\n');
  if (request.method === 'echo') return send({ type: 'result', ok: true, data: request.params });
  if (request.method === 'slow') {
    send({ type: 'progress', percent: 40, stage: 'erase', message: 'Erasing OpSys1' });
    return send({ type: 'result', ok: true, data: { ok: true } });
  }
  if (request.method === 'boom') {
    return send({ type: 'error', code: 'DeviceUnavailable', message: 'access denied' });
  }
  if (request.method === 'never') return;
});
`;

let client: ServiceClient;

before(() => {
  client = new ServiceClient({ command: process.execPath, args: ['-e', FAKE_SERVICE] });
  client.start();
});

after(() => {
  client.stop();
});

test('a result resolves with its data', async () => {
  assert.deepEqual(await client.request('echo', { hello: 'world' }), { hello: 'world' });
});

test('progress reaches the callback before the result', async () => {
  const events: MpviProgress[] = [];
  const data = await client.request<{ ok: boolean }>('slow', {}, (event) => events.push(event));
  assert.deepEqual(data, { ok: true });
  assert.equal(events.length, 1);
  assert.equal(events[0]?.message, 'Erasing OpSys1');
});

test('an error line rejects with its code', async () => {
  await assert.rejects(client.request('boom'), (failure: unknown) => {
    assert.ok(failure instanceof ServiceError);
    assert.equal(failure.code, 'DeviceUnavailable');
    assert.equal(failure.message, 'access denied');
    return true;
  });
});

test('stop rejects whatever is still pending', async () => {
  const pending = client.request('never');
  client.stop();
  await assert.rejects(pending, /stopped/);
});
