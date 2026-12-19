# Dioptas 0.16.0 — Live ZeroMQ streaming, per-module rotation & EuXFEL performance

Dioptas `0.16.0` introduces pure-Rust live ZeroMQ detector streaming with multi-configuration routing and live darks, per-module in-plane rotation distortion calibration (`dioptrin 0.21.0`), major EuXFEL loading/streaming/caching optimizations (including a team-shared proposal cache, SIMD trimmed-mean dark kernels, progressive streaming, and parallel companion loading), a unified workspace-top loading bar, faster combined integration with deferred project startup, and a redesigned Configuration bar.

## What's new since 0.15.0

- **Pure-Rust live ZeroMQ streaming (`#383`, `#384`, `#385`, `#386`, `#389`, `#390`, `#391`):** added a built-in pure-Rust ZeroMQ stream receiver (Karabo Bridge and Metro/metropc protocols) with a ring buffer, opt-in Stream UI and Settings toggle, multi-configuration and multi-endpoint routing, train-ID synchronization (including `±2` Varex train offsets), buffered shot retention during saved-run review and pause, coordinated Runs/Live playback, live dark capture with separated manual and automatic dark correction, and disconnected stream preset restoration from `.dio` projects.
- **Per-module in-plane rotation & `dioptrin 0.21.0` (`#382`):** added per-module in-plane rotation distortion calibration, an Eiger2 9M distortion fixture and manual walkthrough, and updated `dioptrin` to `0.21.0`.
- **EuXFEL loading, caching & SIMD dark kernels (`#371`, `#372`, `#373`, `#374`, `#376`, `#377`, `#379`, `#380`, `#394`):** added a team-shared proposal cache tier auto-resolved to `<proposal>/usr/Shared/dioptas-cache`, directional run/frame background prefetching with in-flight load cancellation for rapid browsing, parallel persistent companion worker loading, async coalescing disk caching, the zero-dependency SIMD `dioptas-euxfel-kernels` trimmed-mean dark library, locked-instrument fast discovery, and zero-copy packet transport.
- **Progressive web streaming, combined integration & startup speedups (`#375`, `#378`, `#394`):** added adaptive progressive `bf16` streaming (2×2 / 4×4 previews with dual-priority WebSocket frames), optional `--in-process-processor` mode in `dioptas-web`, cached multi-config combination plans and dual-budget worker pools, immediate saved project display with deferred warmup integration, lazy/pooled correction preview rasters, and kept pattern overlay and Glassure actions available during loads.
- **Workspace loading bar, Configuration bar redesign & manual updates (`#378`, `#381`, `#387`, `#388`, `#394`):** replaced per-plot overlays with a slim unified workspace-top loading bar across all modes, redesigned the Configuration bar into compact capsules with a unified **Combination settings** popover matching the EuXFEL run bar, kept correction previews stable during replacement, hardened detached detector readouts, and updated the user manual, guides, and screenshots.

The [changelog](../../changelog.md) lists every change.

## Downloads

### Desktop installers

| System | Installer | Requirements |
| --- | --- | --- |
| macOS, Apple Silicon | `Dioptas_0.16.0_macos_arm64.dmg` | macOS 14 or newer |
| macOS, Intel | `Dioptas_0.16.0_macos_x64.dmg` | macOS 14 or newer |
| Windows, x64 | `Dioptas_0.16.0_windows_x64-setup.exe` | Includes offline WebView2 installer and Visual C++ runtime libraries |
| Linux, x64 | `Dioptas_0.16.0_linux_amd64.deb` | Tested on Ubuntu 22.04 and 24.04 |
| Linux, x64 | `Dioptas_0.16.0_linux_amd64.AppImage` | Ubuntu 24.04 or compatible glibc 2.39+, FUSE 2 |

The macOS installers are Developer ID signed and notarized. The Windows
installer for `0.16.0` is **unsigned** and may show publisher or SmartScreen
warnings (Authenticode signing through SignPath Foundation is planned for an
upcoming release). Linux downloads are unsigned. `SHA256SUMS` accompanies the
downloads; the `.app.tar.gz` files and `latest.json` are for in-app updates.

### JupyterLab / JupyterHub (Linux x86_64)

Install the self-contained `manylinux_2_28` wheel into your JupyterLab or
JupyterHub Python environment (or build from source with
`python3 jupyter/install.py`):

```sh
pip install dioptas_jupyter-0.16.0-py3-none-manylinux_2_28_x86_64.whl
# or on a shared JupyterHub without write access to system site-packages:
pip install --user dioptas_jupyter-0.16.0-py3-none-manylinux_2_28_x86_64.whl
```

See [`jupyter/README.md`](../../jupyter/README.md) and the
[JupyterLab and Web guide](../../manual/src/content/docs/guides/jupyterlab.md)
for full JupyterHub user and administrator deployment instructions.
