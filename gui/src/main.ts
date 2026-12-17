import { app, BrowserWindow, dialog, ipcMain, nativeTheme, screen } from 'electron';
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { promisify } from 'node:util';

import { ServiceClient } from './service-client';

const execFileAsync = promisify(execFile);

const REPO_ROOT = path.resolve(__dirname, '..', '..');
const RULE_NAME = '60-mpvi-flash.rules';
const THEME_SOURCES = new Set<string>(['system', 'light', 'dark']);
const INSTALL_RULE = [
  `install -m 0644 "$1" /etc/udev/rules.d/${RULE_NAME}`,
  'udevadm control --reload-rules',
  'udevadm trigger --subsystem-match=usb',
].join(' && ');

/** The rule ships in resources/ so a zip needs no separate download. */
function rulePath(): string {
  return app.isPackaged
    ? path.join(process.resourcesPath, RULE_NAME)
    : path.join(__dirname, '..', 'resources', RULE_NAME);
}

let win: BrowserWindow | null = null;
let client: ServiceClient | null = null;
let flashPending = false;

function binaryName(): string {
  return process.platform === 'win32' ? 'mpvi-flash.exe' : 'mpvi-flash';
}

/**
 * A packaged app carries the binary; `npm start` uses the source tree.
 * In development the sidecar is `target/release/mpvi-flash`, then
 * `target/debug/mpvi-flash`; `MPVI_FLASH_BIN` overrides both.
 */
function serviceCommand(): { command: string; args: string[] } {
  const override = process.env.MPVI_FLASH_BIN;
  if (override) {
    return { command: override, args: ['service'] };
  }
  if (app.isPackaged) {
    return { command: path.join(process.resourcesPath, binaryName()), args: ['service'] };
  }
  for (const profile of ['release', 'debug']) {
    const candidate = path.join(REPO_ROOT, 'target', profile, binaryName());
    if (fs.existsSync(candidate)) return { command: candidate, args: ['service'] };
  }
  // Nothing to spawn: say what to do, then let the failure surface instead of
  // guessing at a binary.
  console.error(
    '[gui] no sidecar: run `cargo build --release` at the repo root, or set MPVI_FLASH_BIN',
  );
  return { command: path.join(REPO_ROOT, 'target', 'release', binaryName()), args: ['service'] };
}

function startClient(): void {
  client = new ServiceClient(serviceCommand());
  console.error('[gui] sidecar:', client.command, client.args.join(' '));
  client.on('stderr', (text) => process.stderr.write(text));
  client.on('exit', () => {
    if (win && !win.isDestroyed()) win.webContents.send('service:exit');
  });
  client.start();
}

function createWindow(): void {
  const window = new BrowserWindow({
    width: 720,
    height: 400,
    useContentSize: true,
    minWidth: 560,
    minHeight: 260,
    title: 'MPVI Flash',
    backgroundColor: '#12141a',
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
    },
  });
  win = window;

  // Never let the app vanish mid-erase without saying so.
  window.on('close', (event) => {
    if (!flashPending) return;
    event.preventDefault();
    const choice = dialog.showMessageBoxSync(window, {
      type: 'warning',
      buttons: ['Keep flashing', 'Quit anyway'],
      defaultId: 0,
      cancelId: 0,
      title: 'Flash in progress',
      message: 'A flash is still running.',
      detail:
        'Quitting now can leave the device in the bootloader, mid-erase. '
        + 'Keep the window open until it finishes.',
    });
    if (choice === 1) {
      flashPending = false;
      window.destroy();
    }
  });

  window.loadFile(path.join(__dirname, 'renderer', 'index.html'));
}

ipcMain.handle(
  'service:call',
  async (_event, method: string, params?: Record<string, unknown>): Promise<MpviReply> => {
    if (!client) {
      return { ok: false, code: 'ApiError', message: 'the flash service is not running' };
    }
    const isFlash = method === 'flash.start';
    if (isFlash) flashPending = true;
    // A support trail without a UI switch: MPVI_FLASH_VERBOSE=1 makes the sidecar
    // narrate every frame to stderr, which lands in this process's console.
    let request = params ?? {};
    if (verboseRequested() && method === 'device.connect') {
      request = { ...request, verbose: true };
    }
    try {
      const data = await client.request(method, request, (progress) => {
        if (win && !win.isDestroyed()) win.webContents.send('service:progress', progress);
      });
      return { ok: true, data };
    } catch (failure) {
      const error = failure as { code?: MpviErrorCode; message?: string };
      return {
        ok: false,
        code: error.code ?? 'InternalError',
        message: error.message ?? 'request failed',
      };
    } finally {
      if (isFlash) flashPending = false;
    }
  },
);

function verboseRequested(): boolean {
  return /^(1|true|yes)$/i.test(process.env.MPVI_FLASH_VERBOSE ?? '');
}

function currentTheme(): MpviTheme {
  return {
    source: nativeTheme.themeSource,
    effective: nativeTheme.shouldUseDarkColors ? 'dark' : 'light',
  };
}

ipcMain.handle('theme:get', () => currentTheme());

ipcMain.handle('theme:set', (_event, source: string) => {
  if (THEME_SOURCES.has(source)) nativeTheme.themeSource = source as MpviTheme['source'];
  return currentTheme();
});

/** The renderer measured its content; grow or shrink to fit it. */
ipcMain.on('window:fit', (_event, height: number) => {
  if (!win || win.isDestroyed()) return;
  const [width, current] = win.getContentSize();
  const workArea = screen.getDisplayMatching(win.getBounds()).workAreaSize;
  const target = Math.max(260, Math.min(Math.ceil(height), workArea.height - 40));
  if (target !== current) win.setContentSize(width, target, false);
});

/** One password prompt, once per machine; no manual udev work. */
ipcMain.handle('permissions:install', async () => {
  if (process.platform !== 'linux') {
    return { ok: false, message: 'installing USB permissions is Linux-only' };
  }
  try {
    await execFileAsync('pkexec', ['sh', '-c', INSTALL_RULE, 'sh', rulePath()]);
    return { ok: true };
  } catch (failure) {
    const error = failure as { code?: string | number; stderr?: string; message?: string };
    if (Number(error.code) === 126 || Number(error.code) === 127) {
      return { ok: false, message: 'cancelled' };
    }
    return { ok: false, message: String(error.stderr ?? error.message).trim() };
  }
});

ipcMain.handle('dialog:pickImage', async () => {
  const options = {
    title: 'Choose a firmware image',
    properties: ['openFile' as const],
    filters: [{ name: 'Firmware image', extensions: ['bin'] }],
  };
  const parent = win;
  const result = parent
    ? await dialog.showOpenDialog(parent, options)
    : await dialog.showOpenDialog(options);
  return result.canceled ? null : (result.filePaths[0] ?? null);
});

void app.whenReady().then(() => {
  nativeTheme.on('updated', () => {
    if (win && !win.isDestroyed()) {
      win.webContents.send('theme:changed', currentTheme());
    }
  });
  startClient();
  createWindow();
  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
  });
});

app.on('window-all-closed', () => app.quit());

app.on('will-quit', () => {
  client?.stop();
  client = null;
  win = null;
});
