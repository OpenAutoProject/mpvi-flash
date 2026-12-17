/**
 * The DOM writer and event wiring.
 *
 * All state lives in `Session`; all wording lives in `view`. This file applies
 * one View value to the elements and forwards clicks. The theme is the only
 * concern that still owns the document directly.
 */

import { Session } from './session';
import { Panel, View, renderView } from './view';

const $ = <T extends HTMLElement = HTMLElement>(id: string): T => {
  const node = document.getElementById(id);
  if (!node) throw new Error(`missing element #${id}`);
  return node as T;
};

function label(tag: string, className?: string | null, text?: string): HTMLElement {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

/** A name/value list, the shape both the device and image panels use. */
function descriptionList(rows: [string, string][]): HTMLElement {
  const list = label('dl');
  for (const [name, value] of rows) {
    list.append(label('dt', null, name), label('dd', null, value));
  }
  return list;
}

function writePanel(body: HTMLElement, panel: Panel): void {
  body.replaceChildren();
  body.className = panel.className;
  if (panel.text) {
    body.textContent = panel.text;
    return;
  }
  if (panel.name) body.append(label('div', 'image-name', panel.name));
  for (const line of panel.lines) body.append(label('p', line.className, line.text));
  if (panel.rows.length > 0) body.append(descriptionList(panel.rows));
}

function apply(view: View): void {
  const status = $('status');
  status.className = view.status.className;
  status.textContent = view.status.text;

  const reconnect = $<HTMLButtonElement>('reconnect');
  reconnect.textContent = view.connection.label;
  reconnect.disabled = view.connection.disabled;

  writePanel($('device-body'), view.device);
  writePanel($('image-body'), view.image);

  const warnings = $('warnings');
  warnings.replaceChildren();
  warnings.hidden = view.warnings.length === 0;
  for (const warning of view.warnings) {
    warnings.append(label('li', warning.className, warning.text));
  }

  const flash = $<HTMLButtonElement>('flash');
  flash.disabled = view.flash.disabled;
  flash.textContent = view.flash.label;
  $('progress').hidden = view.flash.progressHidden;
  $('progress-fill').style.width = `${view.flash.percent}%`;
  $('progress-percent').textContent = `${view.flash.percent}%`;
  $('progress-stage').textContent = view.flash.stage;

  const banner = $('banner');
  const action = $<HTMLButtonElement>('banner-action');
  banner.hidden = !view.banner.visible;
  banner.className = view.banner.className;
  $('banner-text').textContent = view.banner.text;
  action.hidden = view.banner.action === null;
  action.textContent = view.banner.actionLabel ?? '';
  action.onclick = view.banner.action === 'install-permissions'
    ? () => {
        void session.installPermissions();
      }
    : null;

  // The flash result lives under the button that produced it.
  const flashBanner = $('flash-banner');
  flashBanner.hidden = !view.flashBanner.visible;
  flashBanner.className = view.flashBanner.className;
  $('flash-banner-text').textContent = view.flashBanner.text;

  window.mpvi.fit(document.body.getBoundingClientRect().height);
}

const session = new Session(window.mpvi, () => apply(renderView(session.state)));

// ── theme ────────────────────────────────────────────────────────────

const THEME_KEY = 'mpvi-theme';
let osTheme: MpviTheme['effective'] | null = null;

/** The two buttons reflect the effective theme; the OS picks it on launch. */
function applyTheme(theme: MpviTheme | null): void {
  if (!theme || !theme.effective) return;
  document.documentElement.dataset.theme = theme.effective;
  for (const button of document.querySelectorAll<HTMLElement>('[data-theme-source]')) {
    button.setAttribute(
      'aria-pressed',
      String(button.dataset.themeSource === theme.effective),
    );
  }
}

async function setTheme(source: MpviTheme['source']): Promise<void> {
  applyTheme(await window.mpvi.theme.set(source));
}

async function chooseTheme(source: MpviTheme['source']): Promise<void> {
  if (source === osTheme) {
    // Picking the OS theme means "follow it", not a stored override.
    await setTheme('system');
    localStorage.removeItem(THEME_KEY);
    return;
  }
  await setTheme(source);
  localStorage.setItem(THEME_KEY, source);
}

async function initTheme(): Promise<void> {
  try {
    const theme = await window.mpvi.theme.get();
    osTheme = theme.effective;
    const saved = localStorage.getItem(THEME_KEY);
    if (saved === 'light' || saved === 'dark') {
      await setTheme(saved);
    } else {
      applyTheme(theme);
      localStorage.removeItem(THEME_KEY);
    }
  } catch {
    // Keep the default styling if the main process is not answering.
  }
}

for (const button of document.querySelectorAll<HTMLElement>('[data-theme-source]')) {
  button.addEventListener('click', () => {
    const source = button.dataset.themeSource as MpviTheme['source'] | undefined;
    if (!source) return;
    void chooseTheme(source).catch(() => {});
  });
}
window.mpvi.theme.onChanged((theme) => {
  applyTheme(theme);
  if (theme.source === 'system') osTheme = theme.effective;
});
void initTheme();

// ── wiring ───────────────────────────────────────────────────────────

$('reconnect').addEventListener('click', () => session.toggleConnection());
$('choose').addEventListener('click', () => {
  void session.chooseImage();
});
$('flash').addEventListener('click', () => {
  const image = session.state.image;
  if (!image) return;
  const proceed = window.confirm(
    `Flash firmware v${image.firmware_version} to this device?\n\n`
    + 'This erases the device and cannot be undone. Do not unplug it until it finishes.',
  );
  if (proceed) void session.flash();
});

// Start disconnected; the operator presses Connect when the device is ready.
apply(renderView(session.state));
