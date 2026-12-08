# Dioptas 0.14.0-rc.6 — Rust desktop

The sixth release candidate of the Rust desktop, resolving pre-release audit
findings across calibration, masking, integration, maps, project persistence,
desktop integration, and documentation ahead of `0.14.0` stable.

## What's new since rc.5

- **Project persistence & workflow:** fixed `.dio` and session-recovery reopen
  for custom `.cif` calibrants, fixed `Escape` on Session Recovery dialogs,
  added in-place **Save**, separate **Save As** (pre-filling filename/folder),
  **New project**, and unsaved-changes confirmation on Open/New Project.
- **OS & desktop integration:** added `.dio` / `.poni` OS file associations,
  custom macOS native menu bar, and Windows/Linux single-instance file
  forwarding.
- **Calibration, Mask & Distortion fixes:** fixed multi-configuration
  `apply_distortion` Undo/reset/fallback/pixel-pitch checks, clean cancellation
  for calibration/mask/distortion commands, Calibration **Use mask** overlay
  hiding, Mask mode **Use mask** & **Flip vertically** controls, and removed
  the dead Spot Mask `Iterations` control (while keeping backward compatibility
  with saved projects).
- **Integration, Map, Batch & Export fixes:** re-enabled Map range
  normalization, fixed Map **Mask** toggle to reintegrate only the selected
  image, fixed removing a configuration while combination is active, fixed Cake
  zoom buttons with Azimuthal Profile, Pattern keyboard Auto-Range sync, Figure
  Editor Log-scale switching, 32-bit float TIFF for float/corrected images and
  cakes, decimal precision in Cake CSV/TXT, and `.xye` in Combined Pattern &
  Batch exports.
- **Normalized installer filenames & updated manual:** installer downloads now
  use `Dioptas_0.14.0-rc.6_...`, `manual/` has been updated for the 3-tab
  Calibration workflow and rc.3–rc.5 features, and `manual/package.json` is
  aligned to `MIT`.

The [changelog](../../changelog.md) lists every change.

## Downloads

| System | Installer | Requirements |
| --- | --- | --- |
| macOS, Apple Silicon | `Dioptas_0.14.0-rc.6_macos_arm64.dmg` | macOS 14 or newer |
| macOS, Intel | `Dioptas_0.14.0-rc.6_macos_x64.dmg` | macOS 14 or newer |
| Windows, x64 | `Dioptas_0.14.0-rc.6_windows_x64-setup.exe` | Includes offline WebView2 installer and Visual C++ runtime libraries |
| Linux, x64 | `Dioptas_0.14.0-rc.6_linux_amd64.deb` | Tested on Ubuntu 22.04 and 24.04 |
| Linux, x64 | `Dioptas_0.14.0-rc.6_linux_amd64.AppImage` | Ubuntu 24.04 or compatible glibc 2.39+, FUSE 2 |

The macOS installers are Developer ID signed and notarized. The Windows installer
is **unsigned** and may show publisher or SmartScreen warnings. Linux downloads
are unsigned. `SHA256SUMS` accompanies the downloads; the `.app.tar.gz` files and
`latest.json` are for in-app updates.
