# Code Signing Policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate
by [SignPath Foundation](https://signpath.org/).

This policy applies to Windows installers and executables produced from the
official [Dioptas/Dioptas](https://github.com/Dioptas/Dioptas) repository.

## Team roles

- **Committers and Reviewers:** Maintainers with write access to
  `Dioptas/Dioptas` (currently Clemens Prescher, `@CPrescher`). External
  contributions arrive through pull requests reviewed by a maintainer before
  merging.
- **Approvers:** Project maintainers authorized to approve release signing
  requests in SignPath (currently Clemens Prescher, `@CPrescher`).

## Build and signing process

- Signed Windows binaries are built exclusively by GitHub Actions from clean,
  unmodified commits on `Dioptas/Dioptas` (`.github/workflows/native_windows_artifacts.yml`).
- Dependencies are pinned via `Cargo.lock` and `package-lock.json`, and builds
  run with `--locked` and `npm ci`.
- Automated verification runs unit, integration, headless UI, and installer
  lifecycle checks before any artifact is promoted to a GitHub Release via the
  protected `native-release` environment.

## Privacy policy

Dioptas is an offline-first desktop application for X-ray diffraction data
processing:

- Scientific data, projects, images, calibrations, and settings remain strictly
  local on the user's machine.
- Dioptas does **not** collect telemetry, analytics, crash uploads, or usage
  tracking.
- The only optional network request made by an installed release is checking
  GitHub Releases (`https://github.com/Dioptas/Dioptas/releases/latest/download/latest.json`)
  for newer versions when automatic update checks are enabled (which can be
  disabled in **Settings → General**).
- Optional **Custom actions** configured by the user execute only user-chosen
  local programs when explicitly triggered by the user.
