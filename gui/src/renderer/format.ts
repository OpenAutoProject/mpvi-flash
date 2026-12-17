/** Display formatting shared by the view, the session and their tests. */

export function basename(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

export function formatBytes(bytes: number): string {
  return `${bytes.toLocaleString()} B`;
}

/** The banner text after a flash the device confirmed. */
export function successText(report: MpviReport): string {
  const version = report.info?.firmware_version;
  const running = version != null ? ` (v${version})` : '';
  const note = report.discarded_bytes
    ? ` ${report.discarded_bytes} stale bytes were discarded while resynchronising.`
    : '';
  return `Firmware flashed successfully${running}. The device restarted. `
    + `Press Disconnect before unplugging.${note}`;
}
