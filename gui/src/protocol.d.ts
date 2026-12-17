/**
 * The sidecar's NDJSON contract, as ambient types.
 *
 * Ambient declarations: the renderer loads as a classic script, which cannot
 * import types. `Mpvi*` prefixes avoid DOM name collisions.
 */

type MpviErrorCode =
  | 'DeviceNotFound'
  | 'DeviceUnavailable'
  | 'FirmwareError'
  | 'ApiError'
  | 'InvalidRequest'
  | 'UnknownMethod'
  | 'InternalError';

/** What the preload hands the renderer for one call. */
type MpviReply = { ok: true; data: unknown } | { ok: false; code: MpviErrorCode; message: string };

interface MpviInfo {
  /** The raw device text, e.g. "0121" or "v0121". */
  firmware: string;
  /** The parsed number, or null when the text carries none. */
  firmware_version: number | null;
  hardware: string;
  hardware_version: number | null;
  serial: string;
  part_number: string;
  rom: string;
  security_level: number | null;
}

/** `device.connect` / `device.info`. */
interface MpviDevice {
  /** `bootloader` is only claimed when the bootloader itself answered. */
  state: 'running' | 'bootloader' | 'silent';
  /** Kept for older clients: true only when state is "bootloader". */
  bootloader: boolean;
  info: MpviInfo | null;
}

interface MpviImageSegment {
  name: string;
  type_id: number;
  blocks: number;
  bytes: number;
  erase: boolean;
}

/** `image.load`, plus the token the service assigns. */
interface MpviImage {
  id: string;
  hardware_version: number;
  firmware_version: number;
  part_code: number;
  built: string;
  label: string;
  segments: MpviImageSegment[];
  total_size: number;
}

interface MpviWarning {
  kind: 'hardware-mismatch' | 'same-version' | 'downgrade';
  message: string;
  /** `blocking` refuses the flash before any device write. */
  severity: 'note' | 'warning' | 'blocking';
}

/** `image.plan`: the warnings and whether any of them refuse the flash. */
interface MpviImagePlan {
  blocked: boolean;
  warnings: MpviWarning[];
}

/** One `progress` line, already carrying its operator text. */
interface MpviProgress {
  percent: number;
  stage: string;
  message: string;
  segment?: string;
}

/** The `flash.start` result, successful or not. */
interface MpviReport {
  ok: boolean;
  stage: string;
  reason: string | null;
  message: string | null;
  segment: string | null;
  level: number | null;
  rom: string | null;
  info: MpviInfo | null;
  discarded_bytes: number;
  warnings: MpviWarning[];
}

interface MpviTheme {
  source: 'system' | 'light' | 'dark';
  effective: 'light' | 'dark';
}

interface MpviPermissions {
  ok: boolean;
  message?: string;
}

/** The surface `preload.ts` exposes as `window.mpvi`. */
interface MpviBridge {
  platform: string;
  call(method: string, params?: Record<string, unknown>): Promise<MpviReply>;
  pickImage(): Promise<string | null>;
  installPermissions(): Promise<MpviPermissions>;
  fit(height: number): void;
  theme: {
    get(): Promise<MpviTheme>;
    set(source: MpviTheme['source']): Promise<MpviTheme>;
    onChanged(callback: (theme: MpviTheme) => void): () => void;
  };
  onProgress(callback: (event: MpviProgress) => void): () => void;
  onExit(callback: () => void): () => void;
}

interface Window {
  mpvi: MpviBridge;
}
