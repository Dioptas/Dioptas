# Dioptas 0.16.1 — Windows network-drive fix, adaptive histograms, cake auto-fit & EuXFEL improvements

Dioptas `0.16.1` fixes file loading from Windows mapped network and virtual drives (`os error 87`, updating `dioptrin-io` to `v0.4.5`), adds a **Use current** image background button, switches image/cake histograms to an adaptive `asinh` scale with hover min/max limit tags, auto-fits single-arc cake azimuth with transparent zero backgrounds, names captured combined overlays from exposure metadata, and improves EuXFEL PPU trigger matching, burst shot verification, and Run Bar refresh.

Users upgrading from `0.15.0` also receive all `0.16.0` additions, including pure-Rust live ZeroMQ streaming, per-module in-plane rotation distortion calibration (`dioptrin 0.21.0`), major EuXFEL caching/prefetch/SIMD dark optimizations, progressive web streaming, the unified loading bar, and the redesigned Configuration bar.

## What's new since 0.16.0

- **Windows mapped network & virtual drive fix (`#406`, `dioptrin-io v0.4.5`):** fixed `The parameter is incorrect. (os error 87)` when opening images from mapped network or virtual drives (such as `Q:\`). Added safe fallbacks for unsupported Windows `FileIdInfo` / `GetFileInformationByHandle` and `GetFinalPathNameByHandleW` queries while preserving real I/O errors (`NotFound`, `PermissionDenied`), plus unique case-insensitive filename matching for directory browsing on Windows.
- **Use current image as background (`#400`):** added a **Use current** button under **Integration → Background → Image** to copy the currently displayed detector image (or frame) into the manual background reference without browsing for a file.
- **Adaptive `asinh` intensity histogram & hover limit tags (`#401`):** switched image and cake histograms to an adaptive `asinh` axis centered on the core distribution so signed/background-subtracted data stay smooth across zero and gap sentinels do not crush the signal, and added compact min/max limit tags beside the orange handles on hover/focus/drag (clicking opens Display Settings focused on that limit).
- **Cake single-arc azimuth auto-fit & transparent background (`#403`):** auto-fitted single-arc detector cakes to the covered azimuth range, rendered unmapped zero bins outside the detector transparently against the plot background, excluded zero background bins from cake auto-levels and histograms, and stabilized WebKit `ResizeObserver` layout synchronization.
- **Exposure-aware combined overlay names (`#399`):** named captured combined overlays from exposure metadata (shared EuXFEL run/shot/average, live ZeroMQ train/sequence ID, or source filenames) instead of a generic detector count.
- **EuXFEL PPU trigger matching, burst verification & Run Bar refresh (`#397`):** matched DAMNIT `*sequenceStart` PPU trigger evaluation, retained weak diffuse burst shots with local drift-corrected mean scoring, added a **Refresh** button to reload the current run from GPFS bypassing caches, preserved the active shot index across runs, kept frame navigation available alongside `Shot 1 / 1`, and closed HDF5 handles cleanly on refresh.
- **Manual & maintenance updates (`#396`, `#402`, `#404`, `#405`, `#407`):** updated the user manual for all new features above, increased Jupyter wheel test container `/dev/shm` size, and updated CI/manual dependencies.

The [changelog](../../changelog.md) lists every change.

## Downloads

### Desktop installers

| System | Installer | Requirements |
| --- | --- | --- |
| macOS, Apple Silicon | `Dioptas_0.16.1_macos_arm64.dmg` | macOS 14 or newer |
| macOS, Intel | `Dioptas_0.16.1_macos_x64.dmg` | macOS 14 or newer |
| Windows, x64 | `Dioptas_0.16.1_windows_x64-setup.exe` | Includes offline WebView2 installer and Visual C++ runtime libraries |
| Linux, x64 | `Dioptas_0.16.1_linux_amd64.deb` | Tested on Ubuntu 22.04 and 24.04 |
| Linux, x64 | `Dioptas_0.16.1_linux_amd64.AppImage` | Ubuntu 24.04 or compatible glibc 2.39+, FUSE 2 |

The macOS installers are Developer ID signed and notarized. The Windows
installer for `0.16.1` is **unsigned** and may show publisher or SmartScreen
warnings (Authenticode signing through SignPath Foundation is planned for an
upcoming release). Linux downloads are unsigned. `SHA256SUMS` accompanies the
downloads; the `.app.tar.gz` files and `latest.json` are for in-app updates.

### JupyterLab / JupyterHub (Linux x86_64)

Install the self-contained `manylinux_2_28` wheel into your JupyterLab or
JupyterHub Python environment (or build from source with
`python3 jupyter/install.py`):

```sh
pip install dioptas_jupyter-0.16.1-py3-none-manylinux_2_28_x86_64.whl
# or on a shared JupyterHub without write access to system site-packages:
pip install --user dioptas_jupyter-0.16.1-py3-none-manylinux_2_28_x86_64.whl
```

See [`jupyter/README.md`](../../jupyter/README.md) and the
[JupyterLab and Web guide](../../manual/src/content/docs/guides/jupyterlab.md)
for full JupyterHub user and administrator deployment instructions.
