---
title: JupyterLab and Web
description: Run Dioptas in a browser tab from JupyterLab, JupyterHub, or standalone web mode backed by the native Rust/Dioptrin processor.
---

Dioptas can run in a browser tab backed by the native Rust/Dioptrin `dioptas-processor` on a remote Linux or macOS server. In JupyterLab or JupyterHub, it appears as a **Dioptas** tile in the **`+` Launcher** via `jupyter-server-proxy` and opens into its own full browser tab with Calibration, Mask, Integration, Batch, and Map.

Because scientific processing and file I/O stay on the server, you can explore large detector datasets on a beamline or HPC cluster without copying files to your laptop. Large detector frames are streamed over binary WebSockets using `bf16` display encoding, adaptive 2-pass `2 × 2` block-mean progressive streaming, optional `deflate-raw` compression (when negotiated and beneficial for frames above 64 KiB), and 2 MiB chunking so multi-megapixel images pass reliably through JupyterHub proxies.

## Installing in JupyterLab or JupyterHub

### Option 1: Prebuilt wheel (recommended for end users)

On 64-bit Linux (`manylinux_2_28`), install the self-contained wheel into the Python environment that runs your Jupyter server:

```sh
pip install dioptas_jupyter-*.whl
```

On a shared JupyterHub where the global Python environment is read-only, install into your user site-packages:

```sh
pip install --user dioptas_jupyter-*.whl
```

The wheel bundles `dioptas-web`, `dioptas-processor`, the built frontend, and scientific resources, and declares `jupyter-server-proxy>=4.1` as a dependency. You do not need Node.js or Rust to install a prebuilt wheel.

### Option 2: Build and install from source in one command

From a Dioptas checkout (requires Node.js/npm, Rust/cargo, and Python with `pip` in the active Jupyter environment):

```sh
python3 jupyter/install.py
```

Or using the npm shortcut from the repository root:

```sh
npm run jupyter:install
```

On a shared JupyterHub without write access to the system environment, pass `--user`:

```sh
python3 jupyter/install.py --user
```

By default `jupyter/install.py` checks prerequisites, runs `npm ci` if `node_modules` is missing, builds the frontend (`npm run build`), builds `dioptas-processor` and `dioptas-web` in `--release` mode, stages the self-contained assets, installs `jupyter/` with `pip`, and removes the temporary staged directories in a `finally:` block so the repository stays clean.

Useful options:

| Flag | Purpose |
| --- | --- |
| `--user` | Pass `--user` to `pip install` (shared JupyterHubs). |
| `--force-reinstall` | Reinstall even if the package version has not changed. |
| `--editable` (`-e`) | Development install (`pip install -e jupyter/`): defaults to `--debug` and skips staging copies. |
| `--debug` / `--release` | Choose the Cargo build profile explicitly. |
| `--wheel` | Build a portable wheel into `jupyter/dist/` via `python -m build --wheel jupyter/` instead of installing. |
| `--no-build-isolation` | Pass `--no-build-isolation` to `pip install` or `--no-isolation` to `python -m build` (for offline / air-gapped HPC environments). |
| `--skip-build` | Reuse already-built frontend and Cargo artifacts. |
| `--dry-run` | Print the planned commands without executing them. |

After installing or upgrading, **restart your JupyterLab or JupyterHub server**, open the **`+` Launcher**, and click **Dioptas** (under **Other**).

### Deploying on JupyterHub (users & administrators)

Dioptas works on multi-user **JupyterHub** deployments (such as facility hubs, The Littlest JupyterHub, DockerSpawner, or Zero-to-JupyterHub on Kubernetes) without requiring any hub-wide reverse-proxy rules beyond `jupyter-server-proxy`:

- **Single-user install on a shared JupyterHub:** if you do not have write access to the hub's system Python environment, install the prebuilt Linux wheel (or run `python3 jupyter/install.py --user`) into your user site-packages:

  ```sh
  pip install --user dioptas_jupyter-*.whl
  ```

  Then restart your single-user server from **File → Hub Control Panel → Stop My Server → Start My Server** so JupyterLab reloads the `jupyter-server-proxy` entry point and the `dioptas-jupyter-labextension` Launcher tile. (Refreshing the browser tab alone is not enough.)
- **Hub-wide administrator install:** install `dioptas_jupyter-*.whl` directly into the single-user server image, Conda environment, or HPC software module alongside `jupyterlab>=4` and `jupyter-server-proxy>=4.1`. Because the wheel bundles `dioptas-web`, `dioptas-processor`, the frontend, and scientific resources, no Node.js or Rust toolchain is needed in the runtime image.
- **Reverse-proxy & socket transport:** `jupyter-server-proxy` automatically exposes each user's instance under `/user/<username>/dioptas/` and connects to `dioptas-web` over a private `0600` Unix domain socket by default on Linux and macOS. If a spawner or container setup disallows Unix sockets, set `DIOPTAS_WEB_TCP=1` (and `DIOPTAS_WEB_ALLOWED_HOSTS` if your proxy rewrites `Host`) in `c.Spawner.environment`.
- **Filesystem jailing & per-user state:** to restrict the Server File Dialog and processor file access to a shared data mount, set `DIOPTAS_WEB_ROOT=/path/to/data` in `c.Spawner.environment`. Per-user recovery checkpoints are written with `0700`/`0600` permissions under `$XDG_CACHE_HOME/dioptas-web/` (defaulting to `~/.cache/dioptas-web/`).

## Server File Dialog

In browser mode, native OS file pickers are replaced by the **Server File Dialog**, which browses the filesystem where `dioptas-web` is running:

- **Navigation and filtering**: enter any server path directly, step up to the parent folder, jump to your home folder, create a new folder, sort by **Name**, **Modified**, or **Size**, or filter by file extension (directories are capped at 10,000 displayed entries).
- **Bookmarks (favorites)**: click the star icon in the toolbar to bookmark the current folder for quick access across sessions (stored in your browser).
- **Upload and download**: upload files from your local computer directly into the current server folder (up to 512 MiB per upload), or download files from the server to your computer.
- **Overwrite confirmation**: saving over an existing file on the server prompts for confirmation before replacing it.

## Session persistence across reloads

Each browser tab connects to a pooled `dioptas-processor` session identified by the `?session=<id>` URL query parameter (alphanumeric, `-`, and `_`, up to 64 characters; defaults to `default`):

- **Instant tab reloads**: reloading a tab reconnects to its live `dioptas-processor` in memory without losing calibration, mask, overlays, or loaded images. Use different `?session=...` values in separate tabs to keep independent workspaces.
- **Automatic recovery checkpoints**: when a tab disconnects, when an idle session is evicted, or when `dioptas-web` receives `SIGTERM`/`SIGINT` (for example during a JupyterHub server restart), `dioptas-web` writes a `.dio` recovery checkpoint to `$XDG_CACHE_HOME/dioptas-web/<scope_id>/session_<id>.dio` (defaulting to `~/.cache/dioptas-web/<scope_id>/`, where `<scope_id>` hashes the deployment scope, with owner-only `0700`/`0600` permissions) and restores it automatically on the next connect. Up to 24 recent checkpoints (within 7 days) are retained; older files are pruned automatically. When `--project` / `DIOPTAS_PROJECT` is set, precedence between the startup project and a recovery checkpoint depends on the saved project identity and modification time.
- **Session pool limits**: up to **8** concurrent sessions are kept in memory. Disconnected sessions are evicted after **30 minutes** of inactivity, or least-recently-used when the pool is full.

## EuXFEL / Maxwell integration

When running on EuXFEL Maxwell (with `/gpfs/exfel/exp` mounted) and `extra-data` available, Dioptas exposes an **EXtra-data** workflow for browsing beamline runs directly without exporting intermediate files:

- **Python auto-detection**: `dioptas-jupyter` checks `DIOPTAS_EUXFEL_PYTHON`, then whether `extra_data` is importable in the current Python environment, then Maxwell's official `xfel-current` Jupyter kernel, then EuXFEL Pixi environments, then the newest legacy `/gpfs/exfel/sw/software/xfel_anaconda3/*/bin/python`, before falling back to the current interpreter. You can also install the optional extra (`pip install "dioptas-jupyter[euxfel]"`). In standalone `dioptas-web --euxfel` mode outside Jupyter, pass `--euxfel-python` and `--euxfel-worker` if they are not auto-discovered.
- **Testing outside Maxwell**: set `DIOPTAS_EUXFEL_ENABLE=1` (or pass `--euxfel` to `dioptas-web`) to enable the EuXFEL UI when `/gpfs/exfel/exp` is not present.
- **Opening runs**: in the Server File Dialog, switch to the EuXFEL run picker to list runs for a proposal (`all`, `proc`, or `raw`), open a run directory directly, or click **Open Latest**.
- **EuXFEL run bar**: once a run is open, a compact bar above the workspace provides:
  - **Runs / Live switcher** (when a [Live ZeroMQ stream](/Dioptas/manual/guides/live-streaming/) is connected for the active detector) with background buffering status and **Both live** resume;
  - **Detector selector** and **Lock** toggle (locks the active detector so stepping to a run without it does not auto-switch);
  - **Proposal browser**, run dropdown, previous/next/latest run buttons, **Refresh** (reloads the current run from GPFS, bypassing cached metadata, shots, and frames), and **Auto** (auto-follows newly settled runs in the proposal);
  - **Shots** (filters frames to HED pulse-picker transitions, with shot/frame jump inputs and shot verification badges such as `✓ dt+N`, `~dt+N`, `⚠ dark`, or `No XFEL PPU shot`). The active shot index is preserved when browsing between runs, and frame navigation stays available alongside `Shot 1 / 1` when multiple frames exist;
  - **Average** (averages all frames or filtered PPU shots in the run) and **Dark** (subtracts the median/average of pre-shot dark frames, or leading frames when pre-shot frames are unavailable);
  - **EuXFEL settings** popover: switch **Data** (`all (proc + raw)`, `proc only`, `raw only`), configure **Pulse Picker (PPU)** channel, **Offset / ± (trains)** and **Shot check**, set **Auto Dark → Avg frames**, switch multi-pulse mode (**Step pulses**, **Train mean**, **Train sum**), and inspect or **Clear** the **Run Cache**.
- **Multi-tier run caching and rapid browsing**: Dioptas caches runs across an in-memory LRU tier (automatically bounded by the process file-descriptor limit), a personal persistent disk (or `/dev/shm`) rolling cache, directional background prefetching, and a **team-shared proposal cache** automatically resolved to `<proposal>/usr/Shared/dioptas-cache` on Maxwell. Setting `DIOPTAS_EUXFEL_DISK_CACHE=0` disables both the personal disk cache and the shared proposal cache tier. Stepping quickly across runs or frames cancels superseded in-flight loads automatically.
- **Project and session persistence**: active EuXFEL proposal, run, detector, PPU and dark metadata are saved in `.dio` projects and restored across session recovery.

### Dark correction when switching between Runs and Live

In **Runs**, **Dark** enables Auto dark for the selected detector. **Average** turns Auto dark off and averages the run or the selected shots. Choosing **Dark** again returns to the selected frame and uses the saved dark frame count. To inspect an uncorrected run average, also turn off any manual image background.

To refresh the manual reference, open a run with **Dark** enabled and choose **Background → Image → Use as background**. This replaces the selected detector’s reference and resets scale and offset to 1 and 0. The current frame stays unchanged. The new reference takes priority over an older Live dark. Repeat on another run to update it.

In **Live**, the receiver can use a dark from a run or one captured from beam-off frames. If you have enabled a manual image background and no Live dark is active, the manual background applies to raw Live frames. Select **Dark** to use a Live dark instead.

On a first connection without a proposal, select **Dark** to access **Capture from buffer**. Use only beam-off frames for this. Open a run in **Runs** to make its dark available in **Live**. If loading fails, you can continue watching the stream and select **Retry** when ready.

Dioptas keeps the file selected under **Integration → Background → Image**. It suspends that subtraction while Auto dark is enabled or a Live dark has been applied. If the run has no usable dark frames, **Dark unavailable** means the frame has no dark subtraction. Turn off Auto dark to use the manual background. The independent 1D pattern background is unchanged.

A copied reference is stored per pulse. **Sum** scales it by the number of pulses in the train. **Mean** and individual pulses use it once. The project saves the detector source, proposal, run, frame count and pulse mode. If you select a different detector, Dioptas skips the copied reference even when both detectors have the same dimensions.

### Combining detectors

**Combine patterns**, **Combined cake** and **Auto match** show **Waiting** while the detectors show different runs, a mixture of averages and single shots, or incompatible train IDs. Live and saved shots use the same train tolerance. Varex can differ by up to two train IDs in either direction. Other detectors must agree exactly. You can continue inspecting individual detectors. The selected operations resume when the frames match again.

An amber **Warning** on **Auto match** means the latest fit failed and the previous factors are still in use. The Live status row shows the correction applied to each displayed detector, including a copied run reference.

To browse files while another configuration streams, choose **Keep current image** for the file configuration during source selection. Set **Group** to **Off** to keep it independent. To combine its current frame with each live shot, put both configurations in the same group and select **Allow fixed reference**. Changing the file, stream assignment or group clears this choice. You must enable it again after reopening a project.

## Glassure live data bridge

When running in Web or JupyterLab mode, Dioptas can stream integrated patterns and Batch series directly into [Glassure](https://github.com/CPrescher/Glassure) in full 64-bit precision without writing intermediate files:

- **Toolbar controls**: use **Glassure** (relabels to **Glassure · Live** while **Auto-sync to Glassure** is active) above the Pattern plot to **Send to Glassure (Sample)**, **Send as Background**, **Send Sample + Background (Unsubtracted)**, toggle **Auto-sync to Glassure** so Glassure updates automatically as you step frames or adjust calibration/mask/integration settings, or enable **Include background in Auto-sync**. Combined EuXFEL patterns are named automatically by their shared run number, and overlay/Glassure controls remain usable while new images are loading. In the Batch view, **Send batch to Glassure** transfers the active series.
- **Target configuration**: configure the Glassure target in **Settings → General → Glassure**:
  - **Auto (JupyterLab)**: checks for a sibling same-origin Glassure instance (`../glassure/api/health`) or an explicitly configured `--glassure-url` / `DIOPTAS_GLASSURE_URL`, and communicates via `BroadcastChannel` (or `window.postMessage` for a configured cross-origin URL). If neither is found, select **Glassure Web (glassure.vercel.app)** explicitly.
  - **Glassure Web (glassure.vercel.app)** or **Custom URL**: opens Glassure in a linked browser tab and streams Float64 arrays via `window.postMessage`.
  - **Disabled**: hides the Glassure toolbar controls.

## JupyterLab Launcher extension

The `dioptas-jupyter` package ships a prebuilt JupyterLab extension (`dioptas-jupyter-labextension`) that registers **Dioptas** in the Launcher, **File → New**, and the Command Palette under **X-ray Analysis**. Set `DIOPTAS_SERVER_PROXY_LAUNCHER=1` in the Jupyter server environment to fall back to `jupyter-server-proxy`'s built-in launcher tile instead.

## Standalone web mode

You can run `dioptas-web` directly without JupyterLab from a source checkout (after building the frontend with `npm run build` and the native processor with `cargo build --release -p dioptas-backend`):

```sh
cargo run --release -p dioptas-web -- --port 8080
```

`dioptas-web` is not installed onto `$PATH` by the Python wheel; if you installed a prebuilt wheel, pass the wheel's bundled frontend, processor and resource paths explicitly:

```sh
PKG_DIR="$(python3 -c 'import pathlib, dioptas_jupyter; print(pathlib.Path(dioptas_jupyter.__file__).parent)')"
"$PKG_DIR/_bin/dioptas-web" \
  --dist "$PKG_DIR/_dist" \
  --processor "$PKG_DIR/_bin/dioptas-processor" \
  --resource-dir "$PKG_DIR/_resources" \
  --port 8080
```

`dioptas-web` prints a tokenized URL such as `http://127.0.0.1:8080/?token=...`. Open that URL in your browser.

## Security model and administrator configuration

### Transport and authentication

- **Unix domain socket (default on Linux/macOS under `jupyter-server-proxy`)**: `jupyter-server-proxy` starts `dioptas-web --unix-socket <path>`. `dioptas-web` sets socket permissions to `0600` (owner-only), relies on JupyterHub/JupyterLab for user authentication, and verifies WebSocket `Origin` against `Host` or `X-Forwarded-Host`. Set `DIOPTAS_WEB_TCP=1` if your deployment requires TCP proxying instead of Unix sockets.
- **TCP mode (standalone, Windows, or `DIOPTAS_WEB_TCP=1`)**: `dioptas-web` binds `127.0.0.1` by default and generates a per-launch random access token (64-character hex when generated by `dioptas-web`, or URL-safe when launched by `dioptas_jupyter`; overridable with `--token` or `DIOPTAS_WEB_TOKEN`). Requests must present the token via `?token=...`, `Authorization: Bearer ...`, `X-Dioptas-Token`, or the `HttpOnly; SameSite=Strict` `dioptas_web_token` cookie set when loading `/`. Every request is checked against a `Host` and WebSocket `Origin` allowlist (`127.0.0.1`, `localhost`, `[::1]`, plus any hostnames added via `--allowed-host` or `DIOPTAS_WEB_ALLOWED_HOSTS`) to prevent CSRF, Cross-Site WebSocket Hijacking, and DNS rebinding. For local development only, `--allow-unauthenticated-local` disables token auth.

### Filesystem jail and custom commands

- **Restricting server paths (`--root` / `DIOPTAS_WEB_ROOT`)**: set `DIOPTAS_WEB_ROOT=/path/to/data` (or pass `--root`) to jail both the Server File Dialog (`/api/fs/*`) and all path-bearing WebSocket processor commands to a single directory tree. Unset by default.
- **Custom commands disabled by default**: `custom_command` `save`, `run`, and `delete` operations are blocked over WebSockets unless `dioptas-web` is explicitly started with `--allow-custom-commands`.

### Environment variables and CLI flags

| Environment variable | CLI flag | Description |
| --- | --- | --- |
| `DIOPTAS_WEB_BIN` | — | Explicit path to `dioptas-web` (overrides bundled binary). |
| `DIOPTAS_WEB_DIST` | `--dist <DIR>` | Directory containing built `dist/index.html`. |
| `DIOPTAS_NATIVE_PROCESSOR` | `--processor <PATH>` | Path to `dioptas-processor`. |
| `DIOPTAS_RESOURCE_DIR` | `--resource-dir <DIR>` | Packaged resource directory for `dioptas-processor`. |
| `DIOPTAS_WEB_ROOT` | `--root <DIR>` | Optional root jail for file browsing and processor paths. |
| — | `--start-dir <DIR>` | Initial directory opened by the Server File Dialog. |
| `DIOPTAS_PROJECT` | `--project <PATH>` | Optional `.dio` project preloaded automatically on fresh sessions. |
| `DIOPTAS_GLASSURE_URL` | `--glassure-url <URL>` | Optional paired Glassure URL for the live data bridge. |
| `DIOPTAS_WEB_TCP` | — | Set to `1` to force TCP instead of a Unix domain socket under `jupyter-server-proxy`. |
| `DIOPTAS_WEB_TOKEN` | `--token <SECRET>` | Explicit access token for TCP mode (random per launch if unset). |
| `DIOPTAS_WEB_ALLOWED_HOSTS` | `--allowed-host <HOST>` | Comma-separated extra allowed `Host`/`Origin` hostnames in TCP mode. |
| — | `--allow-unauthenticated-local` | Disable token auth in TCP mode (local development only). |
| — | `--allow-custom-commands` | Allow `custom_command` `save`/`run`/`delete` over WebSocket. |
| `DIOPTAS_EUXFEL_ENABLE` | `--euxfel` | Force-enable EuXFEL EXtra-data integration outside `/gpfs/exfel/exp`. |
| `DIOPTAS_EUXFEL_PYTHON` | `--euxfel-python <PATH>` | Python interpreter with `extra_data` installed. |
| `DIOPTAS_EUXFEL_WORKER` | `--euxfel-worker <PATH>` | Explicit path to `euxfel_worker.py`. |
| `DIOPTAS_EUXFEL_RUN_CACHE_MAX` | — | Maximum number of runs in the in-memory EuXFEL LRU cache (default `16`, `1`–`64`). |
| `DIOPTAS_EUXFEL_CACHE_MB` | — | In-memory EuXFEL run cache cap in MB (default `1024`). |
| `DIOPTAS_EUXFEL_DISK_CACHE` | — | Set to `0` to disable personal persistent disk/shm run caching (also disables the shared proposal cache tier). |
| `DIOPTAS_EUXFEL_DISK_CACHE_DIR` | — | Override directory for personal persistent EuXFEL run cache. |
| `DIOPTAS_EUXFEL_DISK_CACHE_MB` | — | Personal persistent EuXFEL cache cap in MB (default `4096`). |
| `DIOPTAS_EUXFEL_SHARED_CACHE` | — | Set to `0` to disable the team-shared proposal cache tier. |
| `DIOPTAS_EUXFEL_SHARED_CACHE_DIR` | — | Override directory for the team-shared proposal cache (auto-resolves to `<proposal>/usr/Shared/dioptas-cache` on Maxwell). |
| `DIOPTAS_EUXFEL_SHARED_CACHE_MB` | — | Team-shared proposal cache cap in MB (default `16384`). |
| `DIOPTAS_SERVER_PROXY_LAUNCHER` | — | Set to `1` to use `jupyter-server-proxy`'s launcher tile instead of `dioptas-jupyter-labextension`. |
| `DIOPTAS_WEB_TRACE` | — | When set, logs per-action processing, encoding, and transfer timings to stderr. |

## Troubleshooting

- **Dioptas tile does not appear in the Launcher**: restart the JupyterLab or JupyterHub server after installing or upgrading `dioptas-jupyter`. Entry points in `jupyter_serverproxy_servers` are only read when the Jupyter server starts.
- **Verify `jupyter-server-proxy` is installed and enabled**: run `jupyter server extension list` in the same Python environment and confirm `jupyter_server_proxy` is listed and enabled, and check `pip show dioptas-jupyter jupyter-server-proxy`.
- **403 Forbidden behind a reverse proxy in TCP mode**: prefer the default Unix socket mode on Linux/macOS. If TCP mode is required behind a proxy, add the external proxy hostname to `DIOPTAS_WEB_ALLOWED_HOSTS`.
- **Diagnosing slow transfers or processor issues**: set `DIOPTAS_WEB_TRACE=1` in the Jupyter server environment to log per-request timings to the server logs.
