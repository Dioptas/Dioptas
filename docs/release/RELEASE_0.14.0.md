# Dioptas 0.14.0 — Rust desktop & JupyterLab/Web

Dioptas `0.14.0` is the first stable release of the native Rust/React/Tauri
desktop application, paired with `dioptas-web` and `dioptas-jupyter` for
running Dioptas in JupyterLab, JupyterHub, or standalone browser sessions.
Scientific processing runs in Rust/Dioptrin with no Python installation
required on the desktop.

## Highlights of 0.14.0

- **Native Rust/Dioptrin engine:** standalone macOS, Windows, and Linux
  installers with fast 1D/2D azimuthal integration, parallel Batch and Map
  processing, HDF5 master/VDS direct reading, and in-app signed updates.
- **Calibration, Mask, Integration, Batch & Map:** 3-tab Calibration workflow
  with zero-interaction automatic ring calibration, all-ring refinement, and
  detector distortion estimation; interactive geometric/threshold/spot/LA Cosmic
  masking; 2D image corrections including curved-window (spherical-cap)
  absorption; live phase equations of state, overlays, and linked scan maps.
- **Multi-configuration workflows:** combine patterns and cakes across multiple
  detectors (including multi-wavelength `d_A` alignment on Q), synchronize
  grouped file/folder navigation with atomic rollback, and persist everything in
  format-2 `.dio` projects with automatic session recovery.
- **JupyterLab, JupyterHub & Web (`dioptas-jupyter` / `dioptas-web`):** launch
  Dioptas directly from JupyterLab or JupyterHub via `jupyter-server-proxy`
  with progressive `bf16` WebSocket streaming, Server File Dialog, session
  persistence and crash checkpoints, EuXFEL/Maxwell EXtra-data run browsing
  (with Auto-latest and multi-configuration detector sync), and the Glassure
  live data bridge.

## What's new since 0.14.0-rc.6

- **Curved-window (spherical-cap) absorption correction:** added analytical
  curved-window absorption alongside flat-window, cylinder, and sphere
  corrections, including flat-limit stability, grazing-incidence clamping, and
  `.dio` project persistence.
- **JupyterLab, JupyterHub & standalone Web host (`dioptas-web` / `dioptas-jupyter`):**
  added the native web server, `dioptas-jupyter-labextension` Launcher tile,
  one-command source installer (`python3 jupyter/install.py`), `manylinux_2_28`
  Linux wheel pipeline, Server File Dialog (search, sort, mkdir, bookmarks,
  upload/download, overwrite confirmation), pooled sessions with `.dio`
  checkpoints, and Unix-socket / tokenized-TCP security hardening.
- **EuXFEL / Maxwell EXtra-data integration:** added proposal/run browsing,
  **Auto-latest** settled-run polling, multi-pulse handling (`step`/`mean`/`sum`),
  HED pulse-picker filtering, and synchronized multi-configuration detector
  stepping.
- **Glassure live data bridge:** added direct Float64 pattern and Batch series
  streaming to a sibling JupyterLab Glassure instance or Glassure Web,
  including multi-detector combined backgrounds with per-detector scale/offset
  handling.
- **Calibration & multi-configuration hardening:** automatic refinement now
  covers all visible detector rings; hardened multi-configuration distortion
  estimation/application, `d_A` combined cakes (labelled `"q_A^-1"`), grouped
  navigation rollback on `calibrationChange`/`hdf5SourceRequest`, unpadded
  folder stepping (`run_10 → run_9`), and desktop close/update recovery
  checkpoints.

The [changelog](../../changelog.md) lists every change.

## Downloads

### Desktop installers

| System | Installer | Requirements |
| --- | --- | --- |
| macOS, Apple Silicon | `Dioptas_0.14.0_macos_arm64.dmg` | macOS 14 or newer |
| macOS, Intel | `Dioptas_0.14.0_macos_x64.dmg` | macOS 14 or newer |
| Windows, x64 | `Dioptas_0.14.0_windows_x64-setup.exe` | Includes offline WebView2 installer and Visual C++ runtime libraries |
| Linux, x64 | `Dioptas_0.14.0_linux_amd64.deb` | Tested on Ubuntu 22.04 and 24.04 |
| Linux, x64 | `Dioptas_0.14.0_linux_amd64.AppImage` | Ubuntu 24.04 or compatible glibc 2.39+, FUSE 2 |

The macOS installers are Developer ID signed and notarized. The Windows
installer for `0.14.0` is **unsigned** and may show publisher or SmartScreen
warnings (Authenticode signing through SignPath Foundation is planned for the
next release). Linux downloads are unsigned. `SHA256SUMS` accompanies the
downloads; the `.app.tar.gz` files and `latest.json` are for in-app updates.

### JupyterLab / JupyterHub (Linux x86_64)

Install the self-contained `manylinux_2_28` wheel into your JupyterLab or
JupyterHub Python environment (or build from source with
`python3 jupyter/install.py`):

```sh
pip install dioptas_jupyter-0.14.0-py3-none-manylinux_2_28_x86_64.whl
# or on a shared JupyterHub without write access to system site-packages:
pip install --user dioptas_jupyter-0.14.0-py3-none-manylinux_2_28_x86_64.whl
```

See [`jupyter/README.md`](../../jupyter/README.md) and the
[JupyterLab and Web guide](../../manual/src/content/docs/guides/jupyterlab.md)
for full JupyterHub user and administrator deployment instructions.
