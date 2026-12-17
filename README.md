# mpvi-flash

Flash firmware onto an HP Tuners MPVI interface over USB. Recovers a device
left in the bootloader or in programming mode after a failed update, or writes
a known-good image onto a healthy one.

Two front ends over one Rust core:

- **MPVI Flash**, a one-window desktop app: connect, pick a `.bin`, flash.
- **`mpvi-flash`**, a command-line tool.

Tested on the MPVI Pro; the base MPVI is unverified.

**No firmware is included.** You supply the `.bin`. The tool writes it byte
for byte; it never extracts, decrypts or modifies firmware. See
[NOTICE.md](NOTICE.md) for the licence boundary around HP Tuners' files.

- [Install](#install)
- [Using the app](#using-the-app)
- [Command line](#command-line)
- [Troubleshooting](#troubleshooting)
- [Building from source](#building-from-source)
- [License](#license)

## Install

Each platform has its own zip. Nothing is signed, notarised or auto-updating.

| Platform | Archive | Needs |
|----------|---------|-------|
| macOS (Apple silicon) | `mpvi-flash-gui-<version>-mac-arm64.zip` | nothing; libusb is compiled in |
| Windows x64 | `mpvi-flash-gui-<version>-win-x64.zip` | the FTDI D2XX driver |
| Linux x64 | `mpvi-flash-gui-<version>-linux-x64.zip` | GTK 3, NSS, ALSA, GBM; polkit |

Every archive carries the app, the `mpvi-flash` binary (the sidecar),
`NOTICE.md` and `LICENSE`. The Linux archive adds the udev rule and `run.sh`.

### macOS

1. Unzip the archive. You can move `mpvi-flash-gui.app` to Applications.
2. First launch: right-click the app, choose **Open**, then **Open** again.

The build is unsigned, so a double-click shows "cannot be opened because Apple
cannot check it for malicious software". If macOS keeps refusing, clear the
download flag once:

```bash
xattr -dr com.apple.quarantine /Applications/mpvi-flash-gui.app
```

libusb is compiled into the app and the interface is claimed directly: no
kernel extension, no FTDI driver, no Homebrew dependency.

### Windows

1. Unzip the archive anywhere.
2. Run `mpvi-flash-gui.exe`.

The build is unsigned, so Windows shows "Windows protected your PC": choose
**More info**, then **Run anyway**.

The HP Tuners specific FTDI D2XX driver must be installed; it is normally installed alongside the
MPVI's vendor software. Without it the app reports no device. Only one program
can hold the interface, so close any other program that has it open.

### Linux

Nothing is installed. Extract the zip and run `./run.sh`:

```bash
mkdir -p ~/Apps/mpvi-flash-gui
cd ~/Apps/mpvi-flash-gui
unzip ~/Downloads/mpvi-flash-gui-<version>-linux-x64.zip
./run.sh
```

If your unzip tool drops the execute bit:

```bash
chmod +x run.sh mpvi-flash-gui
```

#### Requirements

- x86_64 Linux with glibc. Alpine/musl is not supported; ARM needs an arm64 build.
- GTK 3, NSS, ALSA and GBM, present on normal desktop installs.
- A desktop session with polkit for the permission button.

```bash
sudo apt install libgtk-3-0 libnss3 libasound2 libgbm1   # Debian/Ubuntu
sudo dnf install gtk3 nss alsa-lib mesa-libgbm           # Fedora
sudo pacman -S gtk3 nss alsa-lib mesa                    # Arch
```

Ubuntu 24.04 is the reference desktop; not every distribution is tested.

#### USB permissions

Raw USB access needs permission on `/dev/bus/usb`. The app does not run as
root. If Linux denies the device, the app shows **Install USB permissions**:

1. Click it.
2. Enter your password at the system prompt (polkit).
3. The app writes `/etc/udev/rules.d/60-mpvi-flash.rules` and reconnects.

Without a polkit prompt, install the rule yourself once:

```bash
sudo install -m 0644 resources/60-mpvi-flash.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=usb
```

Then replug the MPVI, or press Connect again. The rule grants the local
desktop user access to the `0403:d018` FTDI device only. To remove it:

```bash
sudo rm /etc/udev/rules.d/60-mpvi-flash.rules
sudo udevadm control --reload-rules
```

#### Why `run.sh` instead of the binary

Ubuntu 23.10+ (including 24.04) restricts unprivileged user namespaces, one of
the two mechanisms Chromium uses for its sandbox. The other, a setuid
`chrome-sandbox`, cannot be set up from an extracted zip. `run.sh` probes the
namespace sandbox and adds `--no-sandbox` only when it is unavailable; where
user namespaces work, the sandbox stays on. Running `./mpvi-flash-gui` directly
on Ubuntu 24.04 can fail with:

```text
The SUID sandbox helper binary was found, but is not configured correctly.
```

The app loads only local files, sets a Content-Security-Policy, uses
`contextIsolation` and has no Node access in the renderer. The Chromium
sandbox is still the preferred second line of defence, which is why `run.sh`
keeps it whenever the kernel allows.

#### Updating and removing

- **Update:** replace the extracted folder with a newer zip. There is no
  updater and no package database entry.
- **Remove:** delete the folder, and the udev rule if you installed it.
- **Menu shortcut (optional):** create
  `~/.local/share/applications/mpvi-flash-gui.desktop` with `Exec` pointing at
  the absolute path of `run.sh`.

## Using the app

The app always opens disconnected.

1. **Connect.** Plug in the MPVI and press Connect. The app reads the device
   identity.
2. **Image.** Choose your `.bin`.
3. **Review the warnings.** A different hardware or firmware version is a
   warning, not a block; the image is written byte for byte.
4. **Flash.** The button asks for confirmation, because the flash erases the
   device. Do not unplug the cable while it runs. The log shows erase,
   program, status, reboot and reconnect.
5. **Done.** Success reads "Firmware update completed!" and the device answers
   at security level 0. Press Disconnect before unplugging.

Nothing is written to USB until you confirm the flash. Connect and Disconnect
are disabled during a flash.

The **Light / Dark** buttons start on the OS appearance; picking the other one
is remembered across launches.

## Command line

The `mpvi-flash` binary sits in the app's `resources/` folder, or in
`target/release/` when built from source.

```text
mpvi-flash info [--verbose]
    Open the device and print its identity and security level.

mpvi-flash image <path>
    Parse a firmware container and print the header and segments.
    No device is opened.

mpvi-flash flash <path> (--dry-run | --write) [--verbose]
    --dry-run prints the plan and stops. --write erases and rewrites the
    device. One of the two is required.

mpvi-flash service
    NDJSON over stdin/stdout for the desktop app.
```

Exit codes: `0` done, `1` failed, `2` usage.

Progress goes to stderr; stdout stays parseable. `--verbose` narrates every
USB frame to stderr.

A typical recovery:

```bash
mpvi-flash info                          # does the device answer?
mpvi-flash image firmware.bin            # is the image readable?
mpvi-flash flash firmware.bin --dry-run  # what will be written?
mpvi-flash flash firmware.bin --write    # erase and write
```

## Troubleshooting

**"No MPVI found"**
Check the cable, then Connect again. On Windows, check the D2XX driver. On
Linux, check `lsusb | grep 0403:d018`.

**Interface unavailable**
Another program holds the FTDI interface: a VM, a serial terminal, another
flash tool. Close it.

**"Install USB permissions" fails (Linux)**
Use the `sudo` commands under [USB permissions](#usb-permissions). A minimal
window manager may have no polkit agent to show the password prompt.

**The window does not appear (Linux)**
Start it from a terminal and read the error. A missing library is named there;
install the packages under [Requirements](#requirements).

**The device is in bootloader mode**
That is the recovery path: Connect and flash normally. The unlock handshake is
skipped when the application firmware is not running.

**A flash failed**
Do not unplug. Run `mpvi-flash info` (from the app's `resources/` folder), or
reopen the app and press Connect. A device that still answers `info` at any
level is recoverable through the bootloader handshake. A device that does not
should be reconnected and checked on the cable.

## Building from source

### Requirements

- Rust 1.85+ (edition 2024)
- Node 22
- Linux only: `pkg-config` and `libudev-dev`

libusb is compiled into the macOS and Linux binaries (the `vendored` feature in
`Cargo.toml`), so they do not depend on a system copy. Windows uses the FTDI
D2XX driver already on the machine.

### Command line

```bash
cargo build --release   # target/release/mpvi-flash
cargo test
```

### Desktop app (development)

```bash
cargo build --release   # the app needs the sidecar
cd gui
npm install
npm start               # compiles the TypeScript, then launches Electron
```

The app finds the sidecar in this order:

1. `MPVI_FLASH_BIN`, an explicit path, e.g.
   `MPVI_FLASH_BIN=/usr/local/bin/mpvi-flash npm start`
2. `target/release/mpvi-flash`, then `target/debug/mpvi-flash` at the repo root

A development run ignores `gui/dist/`, so a stale build is never mistaken for
the current source. A packaged app uses the binary in its `resources/`.

`MPVI_FLASH_VERBOSE=1` makes the sidecar narrate every frame to stderr (the
console `npm start` runs in). The window is unchanged and stdout is untouched.

### Tests

```bash
cargo test
cd gui && npm test
```

`npm test` compiles the sources and tests into `gui/build-test/` first, so a
type error fails the suite. It covers the sidecar client, the session state
machine, the view and the formatting helpers, all in Node with a fake bridge.

### Packaging

Each platform builds its own zip: the archive carries the app plus a sidecar
compiled on that machine.

```bash
cargo build --release
cd gui
npm ci
npm run sidecar   # copies target/release/mpvi-flash[.exe] into resources/
npm run dist      # current platform; or dist:mac / dist:win / dist:linux
```

Output lands in `gui/dist/`. `npm run dist:dir` skips the archive and leaves
the unpacked app (`win-unpacked`, `mac-arm64`, `linux-unpacked`).

`.github/workflows/package.yml` does the same on GitHub Actions: run it by hand
on `main` and it builds one archive per OS. It runs `cargo fmt --check`, clippy,
`cargo test` and `npm test` first, so it never packages a failing commit. The
Linux build uses Ubuntu 22.04 on purpose: the zip inherits its glibc floor.
Windows uploads the unpacked app; the Unix archives keep their own zip because
artifact uploads flatten file modes and the sidecar would arrive
non-executable.

### How the app is wired

- `src/` is the Rust core. `src/api.rs` is the public API; `src/service.rs`
  is the NDJSON service the app talks to: one request per line, exactly one
  `result` or `error` per request, `progress` events before the result.
- `gui/src/main.ts` spawns the sidecar, owns the IPC surface and refuses to
  close the window silently while a flash is running.
- `gui/src/service-client.ts` is the NDJSON client.
- `gui/src/protocol.d.ts` holds the service's message shapes as types, shared
  by the main process and the renderer.
- `gui/src/preload.ts` exposes `window.mpvi`; the renderer has no Node.
- `gui/src/renderer/` is TypeScript with no framework: `session.ts` owns state
  and service calls, `view.ts` turns state into a view value, `app.ts` writes
  it to the DOM. esbuild bundles them into one classic script, because a
  `file://` page cannot load ES modules.

Progress and failure text come from the sidecar's `message` field, so the app
never re-implements the wording.

## License

Copyright (C) 2026 OpenAutoProject contributors

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version. It is distributed WITHOUT ANY WARRANTY; see [LICENSE](LICENSE) for
the full text.

Third-party components and the firmware policy are in [NOTICE.md](NOTICE.md).
