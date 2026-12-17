# Dioptas 0.15.0 — Sample fluorescence, combination auto-match & UI polish

Dioptas `0.15.0` adds 2D sample X-ray fluorescence correction, an enable/disable toggle for loaded image backgrounds, circular loading and integration indicators directly inside plots, continuous multi-detector factor matching with Config-1 scaling, curved detector-mounted window alignment, and an ergonomic redesign of the Configurations and EuXFEL panels.

## What's new since 0.14.0

- **2D sample X-ray fluorescence correction:** added native X-ray fluorescence modeling using embedded XrayDB cross-sections, downstream window/plate/cBN/OIADAC filtering, and masked subtraction across live view, Batch, and Glassure.
- **Image background enable/disable toggle:** added a **Subtract background** toggle under Background → Image so loaded 2D backgrounds can be toggled on/off while preserving filename, scale, offset, counting noise, Undo/Redo, and `.dio` offline persistence.
- **Plot loading and integration indicators:** added circular loading indicators across detector, cake, and pattern plots while opening projects (and startup `--project` loads), plus a subtle indicator in the pattern plot while integration is running or pending.
- **Multi-detector combination & phase extensions:** added continuous auto-matching, overlap edge trimming, Config-1 scaling (`ref_absolute`), per-detector contribution displays, combined pattern capture for **As Overlay**, and automatic phase-line calculation/extension across combined pattern ranges.
- **Curved detector-mounted window & `dioptrin 0.20.4`:** tied curved vacuum-window absorption to calibrated detector geometry (including non-flat pixel surfaces) and updated `dioptrin` to `0.20.4`.
- **Configurations, EuXFEL, and Web (`dioptas-web` / `dioptas-jupyter`):** redesigned Configurations and EuXFEL sidebars, unified control sizing across Integration tabs, added two-tier LRU + persistent rolling EuXFEL run cache, EuXFEL metadata persistence in `.dio` files, collapsed PPU open+close pairs with median dark support, added `--project` / `DIOPTAS_PROJECT` startup project preloading in `dioptas-web`, and named combined EuXFEL patterns in Glassure by shared run number.
- **Stability & rendering fixes:** prevented EuXFEL companion sync hover races, eliminated web double-image flashes and improved disconnect resilience, scoped Mask-mode deferred integration, fixed rotated TIFF background transforms and multi-config caching, and sped up Windows processor checks.

The [changelog](../../changelog.md) lists every change.

## Downloads

### Desktop installers

| System | Installer | Requirements |
| --- | --- | --- |
| macOS, Apple Silicon | `Dioptas_0.15.0_macos_arm64.dmg` | macOS 14 or newer |
| macOS, Intel | `Dioptas_0.15.0_macos_x64.dmg` | macOS 14 or newer |
| Windows, x64 | `Dioptas_0.15.0_windows_x64-setup.exe` | Includes offline WebView2 installer and Visual C++ runtime libraries |
| Linux, x64 | `Dioptas_0.15.0_linux_amd64.deb` | Tested on Ubuntu 22.04 and 24.04 |
| Linux, x64 | `Dioptas_0.15.0_linux_amd64.AppImage` | Ubuntu 24.04 or compatible glibc 2.39+, FUSE 2 |

The macOS installers are Developer ID signed and notarized. The Windows
installer for `0.15.0` is **unsigned** and may show publisher or SmartScreen
warnings (Authenticode signing through SignPath Foundation is planned for an
upcoming release). Linux downloads are unsigned. `SHA256SUMS` accompanies the
downloads; the `.app.tar.gz` files and `latest.json` are for in-app updates.

### JupyterLab / JupyterHub (Linux x86_64)

Install the self-contained `manylinux_2_28` wheel into your JupyterLab or
JupyterHub Python environment (or build from source with
`python3 jupyter/install.py`):

```sh
pip install dioptas_jupyter-0.15.0-py3-none-manylinux_2_28_x86_64.whl
# or on a shared JupyterHub without write access to system site-packages:
pip install --user dioptas_jupyter-0.15.0-py3-none-manylinux_2_28_x86_64.whl
```

See [`jupyter/README.md`](../../jupyter/README.md) and the
[JupyterLab and Web guide](../../manual/src/content/docs/guides/jupyterlab.md)
for full JupyterHub user and administrator deployment instructions.
