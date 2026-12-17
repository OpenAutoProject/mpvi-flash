# NOTICE

This repository contains no HP Tuners firmware, no HP Tuners encryption keys, and no
third-party source code.

## Firmware images

MPVI firmware is HP Tuners' copyrighted work, and is part of HP's "Licensed
System" under their EULA (<https://hptuners.com/eula>), which prohibits
distributing "any files contained within the installer" (§3.1.10) and
reproducing or creating derivative works without written consent (§3.1.2).

- **Do not commit, mirror, host or redistribute an image**, including release
  assets, CI artifacts, Docker layers, test fixtures or forum attachments.
- `mpvi-flash` writes a supplied image to the device byte for byte. It does
  not decrypt, modify or redistribute anything, and does not obtain an image
  for you.
- Recovering a bricked interface without a local VCM Suite install is HP
  Tuners' support case, not something this project can lawfully supply.

This is the project's policy, not legal advice.

## Third-party code in the binaries

- **libusb** (LGPL-2.1-or-later, <https://libusb.info>) is compiled from source
  at build time and linked statically into the macOS and Linux binaries (the
  `vendored` feature), so a downloaded zip needs no system copy. No libusb
  source or object files are stored here. As LGPL-2.1 requires for a statically
  linked library, the relinkable form is available on request through a project
  issue: the libusb version, the build flags and the object files needed to
  relink. libusb itself is unmodified.
- **Electron** (MIT) plus its Chromium and Node components ship inside the GUI
  archives with their own licence files (`LICENSE.electron.txt`,
  `LICENSES.chromium.html`).
- **FTDI D2XX** is a driver installed on the Windows machine (`FTD2XX.dll`); it
  is loaded at runtime and is not redistributed here.

## Scope

The GPL-3.0-or-later license in [`LICENSE`](LICENSE) covers this repository's own code and
documentation. It grants no rights under HP Tuners' intellectual property and no
rights to any firmware image; images remain HP Tuners' work, subject to their
EULA. The corresponding source for every released binary is this repository.
