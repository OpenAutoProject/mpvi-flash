/**
 * The session state machine: every device/image/flash transition lives here.
 *
 * It talks to `MpviBridge` only — no DOM, no window. `app.ts` passes the
 * preload bridge and a repaint callback; tests pass a fake and read `state`.
 */

import { AppState, hiddenBanner, initialState } from './types';
import { successText } from './format';

/** A failure from the sidecar, carrying the documented code. */
interface CallFailure extends Error {
  code?: MpviErrorCode;
}

async function call<T>(
  bridge: MpviBridge,
  method: string,
  params: Record<string, unknown> = {},
): Promise<T> {
  const reply = await bridge.call(method, params);
  if (reply.ok) return reply.data as T;
  const error = new Error(reply.message) as CallFailure;
  error.code = reply.code;
  throw error;
}

function asFailure(value: unknown): CallFailure {
  return value instanceof Error ? (value as CallFailure) : new Error(String(value));
}

function errorText(value: unknown): string {
  const error = asFailure(value);
  if (error.code === 'DeviceNotFound') {
    return 'No MPVI found. Check the cable, then press Connect.';
  }
  if (error.code === 'DeviceUnavailable') {
    return `The interface is not available: ${error.message}`;
  }
  return error.message;
}

/** A busy interface looks like DeviceUnavailable too; only offer the rule for permission. */
function needsUsbPermission(value: unknown, platform: string): boolean {
  const error = asFailure(value);
  return (
    error.code === 'DeviceUnavailable'
    && platform === 'linux'
    && /elevated permissions|access denied/i.test(error.message ?? '')
  );
}

export class Session {
  readonly state: AppState;
  private readonly bridge: MpviBridge;
  private readonly onChange: (state: AppState) => void;

  constructor(bridge: MpviBridge, onChange: (state: AppState) => void) {
    this.state = initialState();
    this.bridge = bridge;
    this.onChange = onChange;

    bridge.onProgress((event) => {
      if (!this.state.flashing) return;
      this.state.percent = event.percent;
      this.state.stageMessage = event.message || event.stage;
      this.notify();
    });
    bridge.onExit(() => {
      this.state.connected = false;
      this.state.info = null;
      this.state.deviceState = 'silent';
      this.state.blocked = false;
      this.state.flashing = false;
      this.state.banner = {
        kind: 'bad',
        text: 'The flash service stopped. Restart the app and reconnect.',
        action: null,
      };
      this.notify();
    });
  }

  private notify(): void {
    this.onChange(this.state);
  }

  toggleConnection(): void {
    if (this.state.flashing) return;
    void (this.state.connected ? this.disconnect() : this.connect());
  }

  async connect(): Promise<void> {
    this.state.busy = true;
    this.notify();
    try {
      const data = await call<MpviDevice>(this.bridge, 'device.connect');
      this.state.connected = true;
      this.state.deviceState = data.state;
      this.state.info = data.info;
      this.state.report = null;
      this.state.banner = hiddenBanner();
      if (this.state.image) await this.planImage();
    } catch (failure) {
      this.state.connected = false;
      this.state.info = null;
      this.state.banner = {
        kind: 'bad',
        text: errorText(failure),
        action: needsUsbPermission(failure, this.bridge.platform)
          ? 'install-permissions'
          : null,
      };
    } finally {
      this.state.busy = false;
      this.notify();
    }
  }

  async disconnect(): Promise<void> {
    this.state.busy = true;
    this.notify();
    let failureText: string | null = null;
    try {
      await call<void>(this.bridge, 'device.close');
    } catch (failure) {
      failureText = errorText(failure);
    }
    this.state.connected = false;
    this.state.info = null;
    this.state.deviceState = 'silent';
    this.state.warnings = [];
    this.state.blocked = false;
    this.state.banner = failureText === null
      ? hiddenBanner()
      : { kind: 'bad', text: failureText, action: null };
    this.state.busy = false;
    this.notify();
  }

  async chooseImage(): Promise<void> {
    const path = await this.bridge.pickImage();
    if (!path) return;
    try {
      const image = await call<MpviImage>(this.bridge, 'image.load', { path });
      this.state.image = { ...image, path };
      this.state.warnings = [];
      this.state.blocked = false;
      this.state.report = null;
      this.state.banner = hiddenBanner();
      if (this.state.connected) await this.planImage();
    } catch (failure) {
      // A file that will not parse blocks the flash, so it reads there.
      this.state.flashBanner = { kind: 'bad', text: errorText(failure), action: null };
    }
    this.notify();
  }

  async planImage(): Promise<void> {
    if (!this.state.connected || !this.state.image) return;
    try {
      const data = await call<MpviImagePlan>(this.bridge, 'image.plan', {
        image: this.state.image.id,
      });
      this.state.warnings = data.warnings;
      this.state.blocked = data.blocked;
    } catch (failure) {
      this.state.warnings = [];
      this.state.blocked = false;
      this.state.flashBanner = { kind: 'bad', text: errorText(failure), action: null };
    }
    this.notify();
  }

  /** The caller confirms the erase; this writes without asking again. */
  async flash(): Promise<void> {
    const image = this.state.image;
    if (
      !this.state.connected
      || !image
      || this.state.flashing
      || this.state.blocked
      || this.state.report?.ok
    ) {
      return;
    }

    this.state.flashing = true;
    this.state.percent = 0;
    this.state.stageMessage = 'Starting…';
    this.state.report = null;
    this.state.flashBanner = hiddenBanner();
    this.notify();

    try {
      const report = await call<MpviReport>(this.bridge, 'flash.start', { image: image.id });
      this.state.report = report;
      if (report.ok) {
        this.state.info = report.info;
        this.state.deviceState = report.info ? 'running' : 'silent';
        this.state.warnings = report.warnings || [];
        this.state.flashBanner = { kind: 'ok', text: successText(report), action: null };
        await this.planImage();
      } else {
        this.state.flashBanner = {
          kind: 'bad',
          text: report.message || 'The flash failed.',
          action: null,
        };
      }
    } catch (failure) {
      this.state.flashBanner = { kind: 'bad', text: errorText(failure), action: null };
      this.state.connected = false;
      this.state.info = null;
    } finally {
      this.state.flashing = false;
      this.notify();
    }
  }

  /** Linux: one pkexec prompt installs the rule the app already carries. */
  async installPermissions(): Promise<void> {
    this.state.banner = {
      kind: null,
      text: 'Waiting for the administrator prompt…',
      action: null,
    };
    this.notify();

    const reply = await this.bridge.installPermissions();
    if (reply.ok) {
      this.state.banner = {
        kind: 'ok',
        text: 'USB permissions installed. Reconnecting…',
        action: null,
      };
      this.notify();
      setTimeout(() => {
        void this.connect();
      }, 800);
      return;
    }

    const text = reply.message === 'cancelled'
      ? 'Permission request cancelled.'
      : `Could not install USB permissions: ${reply.message}`;
    this.state.banner = { kind: 'bad', text, action: 'install-permissions' };
    this.notify();
  }
}
