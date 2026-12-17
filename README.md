# Dioptas

Dioptas is a desktop application for calibration, masking, integration and
exploration of powder X-ray diffraction images, with detector distortion
correction, intensity corrections (including 2D sample X-ray fluorescence and
curved windows), phase references with equations of state, pattern overlays,
multi-detector combination, Batch processing, linked scan maps, and (on
`develop`) live ZeroMQ streaming.

Development on `develop` uses **Rust, React and Tauri**. Scientific processing
runs in Rust/Dioptrin (with optional Metal/CUDA GPU acceleration) over a
Tauri-owned stdio connection; the default desktop runtime needs no Python
installation.

Browse the [online user manual](https://dioptas.github.io/Dioptas/manual/) for
worked walkthroughs, mode guides, JupyterLab/Web deployment, and reference pages.

## Installation

**Native installers are the recommended installation route for the Rust
desktop.** Choose the macOS DMG for Apple Silicon or Intel, the Windows x64
setup executable, or a Linux x64 Debian package or AppImage. See the
[installation guide](manual/src/content/docs/getting-started/installation.md) for requirements and steps.

The current Rust desktop release is
[Dioptas 0.15.0](https://github.com/Dioptas/Dioptas/releases/tag/0.15.0),
with macOS (Developer ID signed and notarized), Windows (currently unsigned;
SignPath Foundation signing planned for an upcoming release), and Linux
installers. The 0.13.x releases remain available for the legacy Qt edition.
See the [0.15.0 release notes](docs/release/RELEASE_0.15.0.md) and
[native installer guide](docs/release/NATIVE_RELEASE.md) for downloads,
requirements, and packaging details.

**`pip install dioptas` installs the legacy Qt/Python edition.** It does not
install the Rust desktop. Existing Python package versions remain available for
legacy workflows and reproducibility; pip distribution of the Rust desktop is
deferred.

### JupyterLab, JupyterHub & Web

Dioptas can also run in a browser tab from **JupyterLab** or **JupyterHub**
(via `jupyter-server-proxy`) or standalone with `dioptas-web`, backed by the
native Rust/Dioptrin processor on the server.

- **Prebuilt Linux wheel (`manylinux_2_28_x86_64`):** download
  `dioptas_jupyter-0.15.0-py3-none-manylinux_2_28_x86_64.whl` from the
  [releases page](https://github.com/Dioptas/Dioptas/releases/tag/0.15.0) and
  run `pip install dioptas_jupyter-*.whl` (or `pip install --user` on a shared
  JupyterHub), then restart your Jupyter server.
- **From source:** run `python3 jupyter/install.py` (add `--user` on a shared
  JupyterHub).

See [`jupyter/README.md`](jupyter/README.md) and the
[JupyterLab and Web guide](manual/src/content/docs/guides/jupyterlab.md) for
JupyterHub user and administrator deployment instructions.

## Run the development application

Install Node/npm, Rust, a C/C++ compiler, CMake, Git and the platform prerequisites
for Tauri, then run:

```sh
git clone --branch develop https://github.com/Dioptas/Dioptas.git
cd Dioptas
npm ci
npm run tauri:dev
```

See the [development guide](DEVELOPMENT.md) for example data,
packaging, headless checks and workflow details, and the
[native qualification inventory](docs/parity/NATIVE_FUNCTIONAL_COVERAGE.md) for
coverage and remaining limitations. Branch promotion does not constitute a new
binary release or a claim of complete Qt parity.

## Branches and released Qt versions

- **`develop`**: active Rust/React/Tauri development.
- **[`legacy/qt`](https://github.com/Dioptas/Dioptas/tree/legacy/qt)**: the preserved
  Qt/Python development line, starting at the former `develop` tip
  `253d0fda505d4f9b159644050efe2f574ce8a3d9` (Qt 0.13.0).
- **`main` and stable Qt release tags**: the existing Qt release history.
- **`codex/rust-desktop`**: retained as a compatibility branch for existing
  desktop feature worktrees; new desktop work should target `develop`.

The stable 0.13.x [downloads](https://github.com/Dioptas/Dioptas/releases),
[PyPI package](https://pypi.org/project/dioptas/) and
[Read the Docs manual](https://dioptas.readthedocs.io/) describe released Qt
versions. For Qt installation, development and maintenance, use the
[legacy Qt guide](https://github.com/Dioptas/Dioptas/blob/legacy/qt/README.md):

```sh
git clone --branch legacy/qt https://github.com/Dioptas/Dioptas.git Dioptas-qt
```

The Qt/Python application, packaging and Python test suite live on `legacy/qt`.
`develop` retains frozen independent reference data, exercised by Rust and
headless UI tests. See [reference data and cleanup](docs/architecture/REFERENCE_DATA.md).
New scientific desktop commands belong in `backend`.

The Rust desktop workflow owns native processor, Tauri host, headless UI and
independent reference checks. Qt CI and branch packages target `legacy/qt` and
`main`. The inherited Qt release workflow rejects tags outside the legacy Qt
line; native installer workflows build and test candidates without publishing.

## Code signing

Free Windows code signing is provided by [SignPath.io](https://signpath.io/),
certificate by [SignPath Foundation](https://signpath.org/). See the
[Code Signing Policy](docs/release/CODE_SIGNING_POLICY.md).

## Maintainer

Clemens Prescher (clemens.prescher@gmail.com)
