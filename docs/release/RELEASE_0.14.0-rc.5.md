# Dioptas 0.14.0-rc.5 — Rust desktop

The fifth release candidate of the Rust desktop. It upgrades the processing
engine to Dioptrin 0.20.1 and `dioptrin-io` 0.4.4, introduces zero-interaction
automatic calibration, a redesigned three-tab Calibration workflow with single-
and multi-configuration detector distortion correction, automatic tiled
detector gap masking, and broad UI/UX polish across the workspace.

## What's new since rc.4

- **Zero-interaction automatic calibration:** auto-detects calibrants from
  filenames, supports built-in and CIF calibrants, displays live progress and
  matched ring peaks, and refines full geometry in a single step (#313–#316).
- **Redesigned Calibration workflow and Dioptrin 0.20.1:** streamlined
  **Calibrate**, **Validate**, and **Manual** tabs with wavelength mismatch
  diagnostics and polarization `rot3` estimation (#317).
- **Single- and multi-configuration detector distortion correction:** fit,
  preview, apply, reset, and export (`.spline` / NeXus `.h5`) distortion models
  (`bow_z`, `smooth_spline`, `radial_optical`, `per_module`) across one or
  several calibrated configurations (#317, #323).
- **Automatic detector gap masking:** detects tiled detector modules and
  strict-sentinel inter-module gaps (e.g., Pilatus, Eiger) on first load with
  1-click **Undo** in the footer (#319).
- **UI/UX polish and legacy TIFF support:** ergonomics and layout refinements
  across Settings, Calibration, dialogs, and footer (#320–#322), plus
  `dioptrin-io` 0.4.4 support for single-channel scientific TIFFs (such as
  older PerkinElmer XRD frames) that omit `PhotometricInterpretation` (#324).

The [changelog](../../changelog.md) lists every change.

## Downloads

| System | Installer | Requirements |
| --- | --- | --- |
| macOS, Apple Silicon | `Dioptas-Desktop_0.14.0-rc.5_macos_arm64.dmg` | macOS 14 or newer |
| macOS, Intel | `Dioptas-Desktop_0.14.0-rc.5_macos_x64.dmg` | macOS 14 or newer |
| Windows, x64 | `Dioptas-Desktop_0.14.0-rc.5_windows_x64-setup.exe` | Includes offline WebView2 installer and Visual C++ runtime libraries |
| Linux, x64 | `Dioptas-Desktop_0.14.0-rc.5_linux_amd64.deb` | Tested on Ubuntu 22.04 and 24.04 |
| Linux, x64 | `Dioptas-Desktop_0.14.0-rc.5_linux_amd64.AppImage` | Ubuntu 24.04 or compatible glibc 2.39+, FUSE 2 |

The macOS installers are Developer ID signed and notarized. The Windows installer
is **unsigned** and may show publisher or SmartScreen warnings. Linux downloads
are unsigned. `SHA256SUMS` accompanies the downloads; the `.app.tar.gz` files and
`latest.json` are for in-app updates.

### Updating from earlier release candidates

Install rc.5 over the previous candidate; settings are kept. Release candidates
are not offered through the in-app update button: it follows GitHub's latest
stable release, so it will first offer the stable 0.14.0.

## Testing this candidate

Keep original projects and save test sessions under new names. Qt and the Rust
desktop keep separate settings.

In particular, please check:

- **Auto-calibration** across your detectors and calibrants (including CIF
  calibrants and off-center exposures).
- **Single- and multi-configuration distortion correction** in
  **Calibration → Validate → Distortion correction…**: fitting, previewing,
  applying, resetting, and exporting `.spline` or NeXus `.h5` files.
- **Automatic inter-module gap masking** on tiled detectors (Pilatus, Eiger)
  and its 1-click **Undo** action in the footer.
- **Legacy PerkinElmer / Varex TIFFs** and multi-configuration calibration
  workflows.

When reporting an issue, include the operating system, this version, the steps to
reproduce it, and a small example file where possible.

## Tested scope and remaining limits

The automated qualification exercises installed applications with the source
checkout unavailable, packaged Rust processing, native IPC, and project/export
round trips. Windows and Debian packages also undergo upgrade/uninstall tests.
Continuous integration runs the native tests on Windows for every change and
the headless interface checks on Windows for every merge.

macOS qualification uses native Apple Silicon and Intel macOS 15 runners; macOS
14 is the declared minimum. Windows qualification uses an x64 Windows Server
2022 runner, and the processor and interface checks have also been run on
Windows 11. Linux qualification uses Ubuntu with a virtual X11 display and
software rendering; physical GPUs, Wayland and other distributions need further
testing. ARM64 Windows/Linux and universal macOS installers are not provided.

A growing Live HDF5 master is read with the file list it had when a run started;
data files added later are picked up by the next run.

This candidate does not claim complete Qt feature or detector equivalence.
`pip install dioptas` continues to install the legacy Qt edition.
