/**
 * Pure presentation: state in, a View value out.
 *
 * Nothing here touches the DOM. `app.ts` writes this value to the elements, so
 * every rule below is testable with plain objects.
 */

import { AppState, Banner, BannerAction } from './types';
import { basename, formatBytes } from './format';

export interface Line {
  className: string;
  text: string;
}

export interface Panel {
  className: string;
  /** Non-empty means the muted empty state; lines and rows are then unused. */
  text: string;
  /** The image file name, when the panel has one. */
  name: string;
  lines: Line[];
  rows: [string, string][];
}

export interface View {
  status: Line;
  connection: { label: string; disabled: boolean };
  device: Panel;
  image: Panel;
  warnings: Line[];
  flash: {
    disabled: boolean;
    label: string;
    progressHidden: boolean;
    percent: number;
    stage: string;
  };
  flashBanner: View['banner'];
  banner: {
    visible: boolean;
    className: string;
    text: string;
    action: BannerAction | null;
    actionLabel: string | null;
  };
}

export function renderView(state: AppState): View {
  return {
    status: statusOf(state),
    connection: connectionOf(state),
    device: deviceOf(state),
    image: imageOf(state),
    warnings: state.warnings.map((warning) => ({
      className: warning.severity,
      text: warning.message,
    })),
    flash: flashOf(state),
    banner: bannerOf(state.banner),
    flashBanner: bannerOf(state.flashBanner),
  };
}

function statusOf(state: AppState): Line {
  if (state.flashing) return { className: 'chip busy', text: 'flashing' };
  if (!state.connected) return { className: 'chip off', text: 'not connected' };
  if (state.deviceState === 'bootloader') return { className: 'chip busy', text: 'bootloader' };
  if (state.deviceState === 'silent') return { className: 'chip off', text: 'no response' };
  return { className: 'chip on', text: 'connected' };
}

function connectionOf(state: AppState): { label: string; disabled: boolean } {
  const label = state.busy
    ? (state.connected ? 'Disconnecting…' : 'Connecting…')
    : (state.connected ? 'Disconnect' : 'Connect');
  return { label, disabled: state.flashing || state.busy };
}

function deviceOf(state: AppState): Panel {
  if (!state.connected) {
    return {
      className: 'muted',
      text: 'No device connected. Plug in the MPVI and press Connect.',
      name: '',
      lines: [],
      rows: [],
    };
  }

  const lines: Line[] = [];
  if (state.deviceState === 'bootloader') {
    lines.push({
      className: 'notice',
      text: 'The device is in bootloader mode. It will flash without the unlock handshake.',
    });
  }
  if (state.deviceState === 'silent') {
    // Not bootloader: nothing answered at all. Say so instead of guessing.
    lines.push({
      className: 'warn',
      text: 'The device is not answering: no firmware, hardware or bootloader reply. '
        + 'Check the cable, then press Connect again.',
    });
  }

  const info = state.info;
  const rows: [string, string][] = info
    ? [
        ['Firmware', deviceVersion(info.firmware_version, info.firmware)],
        ['Hardware', deviceVersion(info.hardware_version, info.hardware)],
        ['Serial', info.serial || '—'],
      ]
    : [];

  return { className: '', text: '', name: '', lines, rows };
}

/** The parsed number when the device gave one; otherwise its raw text. */
function deviceVersion(number: number | null, text: string): string {
  return number !== null ? `v${number}` : (text || '—');
}

function imageOf(state: AppState): Panel {
  const image = state.image;
  if (!image) {
    return {
      className: 'muted',
      text: 'No image selected.',
      name: '',
      lines: [],
      rows: [],
    };
  }

  return {
    className: '',
    text: '',
    name: basename(image.path),
    lines: [],
    rows: [
      ['Firmware', `v${image.firmware_version}`],
      ['Hardware', `v${image.hardware_version}`],
      ['Size', formatBytes(image.total_size)],
    ],
  };
}

function flashOf(state: AppState): View['flash'] {
  // A completed flash disables the button until another image or connection.
  // A silent device has nothing to talk to; bootloader mode can still be flashed.
  const canFlash =
    state.connected
    && state.deviceState !== 'silent'
    && Boolean(state.image)
    && !state.blocked
    && !state.flashing
    && !state.report?.ok;
  return {
    disabled: !canFlash,
    label: state.flashing ? 'Flashing…' : 'Flash',
    progressHidden: !state.flashing,
    percent: state.percent,
    stage: state.stageMessage,
  };
}

function bannerOf(banner: Banner): View['banner'] {
  return {
    visible: banner.kind !== null || banner.text !== '',
    className: banner.kind ? `banner ${banner.kind}` : 'banner',
    text: banner.text,
    action: banner.action,
    actionLabel: banner.action === 'install-permissions' ? 'Install USB permissions' : null,
  };
}
