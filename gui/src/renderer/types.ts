/** The renderer's state as one value: the session writes it, the view reads it. */

export type DeviceState = MpviDevice['state'];

/** A chosen image carries the path the user picked; the service only knows its token. */
export interface ChosenImage extends MpviImage {
  path: string;
}

export type BannerKind = 'ok' | 'bad' | null;

/** A banner action the view can name; app.ts owns the handler. */
export type BannerAction = 'install-permissions';

export interface Banner {
  kind: BannerKind;
  text: string;
  action: BannerAction | null;
}

export interface AppState {
  connected: boolean;
  deviceState: DeviceState;
  info: MpviInfo | null;
  image: ChosenImage | null;
  warnings: MpviWarning[];
  blocked: boolean;
  /** A connect or disconnect is in flight. */
  busy: boolean;
  flashing: boolean;
  percent: number;
  stageMessage: string;
  report: MpviReport | null;
  /** Device panel: connect, permission and service messages. */
  banner: Banner;
  /** Flash panel: how the last flash ended. */
  flashBanner: Banner;
}

export function hiddenBanner(): Banner {
  return { kind: null, text: '', action: null };
}

export function initialState(): AppState {
  return {
    connected: false,
    deviceState: 'silent',
    info: null,
    image: null,
    warnings: [],
    blocked: false,
    busy: false,
    flashing: false,
    percent: 0,
    stageMessage: '',
    report: null,
    banner: hiddenBanner(),
    flashBanner: hiddenBanner(),
  };
}
