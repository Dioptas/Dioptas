# Dioptas for JupyterLab

Launch Dioptas from JupyterLab's **`+` Launcher** into its own full browser tab, backed by the native Rust/Dioptrin `dioptas-processor` running on the Jupyter server.

For the full user and administrator guide (Server File Dialog, session persistence, EuXFEL/Maxwell integration, security model, and troubleshooting), see the [JupyterLab and Web manual](../manual/src/content/docs/guides/jupyterlab.md).

## Install from a prebuilt wheel

On 64-bit Linux (`manylinux_2_28`), install the self-contained wheel into the Python environment that runs JupyterLab/JupyterHub:

```sh
pip install dioptas_jupyter-*.whl
# or on a shared JupyterHub:
pip install --user dioptas_jupyter-*.whl
```

Restart your JupyterLab/JupyterHub server, click **`+`** to open the Launcher, and click **Dioptas** (under **Other**).

### JupyterHub deployment notes

- **End users on a shared JupyterHub:** after `pip install --user dioptas_jupyter-*.whl` (or `python3 jupyter/install.py --user`), restart your single-user server via **File → Hub Control Panel → Stop My Server → Start My Server** so JupyterLab picks up the `jupyter-server-proxy` entry point and the prebuilt labextension.
- **Hub administrators (Docker / Kubernetes / TLJH / HPC modules):** install `dioptas_jupyter-*.whl` into the single-user server environment (requires `jupyterlab>=4` and `jupyter-server-proxy>=4.1`; no Node.js or Rust needed). `jupyter-server-proxy` serves each user under `/user/<username>/dioptas/` over a private `0600` Unix socket by default; configure optional `DIOPTAS_WEB_ROOT`, `DIOPTAS_WEB_TCP=1`, or `DIOPTAS_EUXFEL_PYTHON` via `c.Spawner.environment`.

## One-command build and install from source

From a Dioptas checkout (requires Node.js/npm, Rust/cargo, and Python with `pip` in the active Jupyter environment):

```sh
python3 jupyter/install.py
# or:
npm run jupyter:install
```

Common options:

```sh
python3 jupyter/install.py --user                # shared JupyterHub user install
python3 jupyter/install.py --editable            # dev mode (debug build, pip install -e jupyter/)
python3 jupyter/install.py --wheel               # build a portable wheel in jupyter/dist/
python3 jupyter/install.py --no-build-isolation  # offline / air-gapped HPC install
python3 jupyter/install.py --skip-build          # reuse existing frontend and Cargo artifacts
python3 jupyter/install.py --force-reinstall     # reinstall even if the version is unchanged
python3 jupyter/install.py --dry-run             # print planned commands without executing
```

By default `jupyter/install.py` builds the frontend (`npm run build`), `dioptas-processor`, and `dioptas-web` in release mode, stages the self-contained wheel assets, installs `jupyter/` into the active Python environment, and always cleans the staged `_bin/`, `_dist/`, and `_resources/` directories afterward.

## Standalone web mode (without JupyterLab)

`dioptas-web` is not installed as a `$PATH` console script by the Python wheel. Run it from a source checkout with Cargo (after building the frontend with `npm run build` and the native processor with `cargo build --release -p dioptas-backend`), or invoke the binary bundled inside an installed `dioptas_jupyter` package with its bundled asset paths:

```sh
# From a source checkout:
cargo run --release -p dioptas-web -- --port 8080

# Or locate and run the binary bundled in an installed wheel:
PKG_DIR="$(python3 -c 'import pathlib, dioptas_jupyter; print(pathlib.Path(dioptas_jupyter.__file__).parent)')"
"$PKG_DIR/_bin/dioptas-web" \
  --dist "$PKG_DIR/_dist" \
  --processor "$PKG_DIR/_bin/dioptas-processor" \
  --resource-dir "$PKG_DIR/_resources" \
  --port 8080
```

Open the tokenized URL printed by `dioptas-web` (for example `http://127.0.0.1:8080/?token=...`) in your browser.

## Sessions, transport, and security

- **Sessions**: `?session=<id>` (defaults to `default`) reconnects tab reloads to the live `dioptas-processor` in an 8-session pool (30-minute idle TTL), supports `--project` / `DIOPTAS_PROJECT` startup preloading, and writes automatic `.dio` recovery checkpoints to `$XDG_CACHE_HOME/dioptas-web/<scope_id>/` (or `~/.cache/dioptas-web/<scope_id>/`) on disconnect, eviction, and `SIGTERM`/`SIGINT`.
- **Wire transport**: Binary WebSocket frames use `bf16` display raster encoding, adaptive 2-pass `2 × 2` block-mean progressive streaming for primary detector images, optional `deflate-raw` compression (when negotiated and beneficial above 64 KiB), and 2 MiB chunking.
- **JupyterLab Launcher extension**: Ships `dioptas-jupyter-labextension` (Launcher tile, File → New, and Command Palette under *X-ray Analysis*). Set `DIOPTAS_SERVER_PROXY_LAUNCHER=1` to fall back to `jupyter-server-proxy`'s launcher entry.
- **EuXFEL / Maxwell integration**: Automatically enabled when `/gpfs/exfel/exp` is mounted and `extra_data` is importable (or forced via `DIOPTAS_EUXFEL_ENABLE=1`), providing proposal/run browsing, **Auto** settled-run following, multi-pulse handling, HED pulse-picker filtering with shot verification, run averaging, pre-shot **Auto dark**, multi-tier LRU + persistent disk + (on `develop`) team-shared proposal caching (`usr/Shared/dioptas-cache`), `.dio` metadata persistence, and coordinated switching between saved **Runs** and live ZeroMQ streams.
- **Live ZeroMQ streaming (`develop`)**: Pure-Rust Karabo Bridge and Metro ZeroMQ receiver with ring buffer, multi-configuration routing, live dark capture, and linked multi-detector playback (enable via **Settings → General → Show live stream control**).
- **Glassure live data bridge**: Stream full-precision Float64 patterns and Batch series directly to a sibling JupyterLab Glassure instance (`../glassure/api/health`), a configured `--glassure-url` / `DIOPTAS_GLASSURE_URL`, or **Glassure Web (glassure.vercel.app)** with optional **Auto-sync to Glassure**, configured under **Settings → General → Glassure**.
- **Security**: Under `jupyter-server-proxy` on Linux/macOS, `dioptas-web` listens on a private `0600` Unix domain socket by default (set `DIOPTAS_WEB_TCP=1` to force TCP). In TCP mode (standalone or Windows), `dioptas-web` requires a per-launch random token and enforces a `Host` and WebSocket `Origin` allowlist (`127.0.0.1`, `localhost`, `[::1]`, plus `DIOPTAS_WEB_ALLOWED_HOSTS`). `custom_command` `save`/`run`/`delete` operations are disabled unless `--allow-custom-commands` is passed.

## Environment variables and CLI flags

| Environment variable | CLI flag | Description |
| --- | --- | --- |
| `DIOPTAS_WEB_BIN` | — | Explicit path to `dioptas-web` |
| `DIOPTAS_WEB_DIST` | `--dist <DIR>` | Explicit path to the built `dist/` directory |
| `DIOPTAS_NATIVE_PROCESSOR` | `--processor <PATH>` | Explicit path to `dioptas-processor` (implies subprocess mode unless `--in-process-processor`) |
| `DIOPTAS_WEB_SUBPROCESS_PROCESSOR` | `--subprocess-processor` | Set to `1` to run `dioptas-processor` in a separate subprocess instead of in-process |
| `DIOPTAS_WEB_IN_PROCESS_PROCESSOR` | `--in-process-processor` | Force in-process native backend execution inside `dioptas-web` |
| `DIOPTAS_RESOURCE_DIR` | `--resource-dir <DIR>` | Explicit path to packaged processor resources |
| `DIOPTAS_WEB_ROOT` | `--root <DIR>` | Restrict the server file browser and WS processor paths to a root directory (unrestricted by default) |
| — | `--start-dir <DIR>` | Initial directory for the server file browser |
| `DIOPTAS_PROJECT` | `--project <PATH>` | Optional `.dio` project preloaded on fresh sessions |
| `DIOPTAS_GLASSURE_URL` | `--glassure-url <URL>` | Optional paired Glassure URL for the live data bridge |
| `DIOPTAS_WEB_TCP` | — | Set to `1` to force TCP instead of a Unix domain socket under `jupyter-server-proxy` |
| `DIOPTAS_WEB_TOKEN` | `--token <SECRET>` | Explicit access token for TCP mode (auto-generated per launch if unset) |
| `DIOPTAS_WEB_ALLOWED_HOSTS` | `--allowed-host <HOST>` | Comma-separated extra allowed `Host`/`Origin` hostnames for TCP mode |
| — | `--allow-unauthenticated-local` | Disable token auth in TCP mode (local development only) |
| — | `--allow-custom-commands` | Allow `custom_command` `save`/`run`/`delete` over WebSocket |
| `DIOPTAS_EUXFEL_ENABLE` | `--euxfel` | Force-enable EuXFEL EXtra-data integration outside `/gpfs/exfel/exp` |
| `DIOPTAS_EUXFEL_PYTHON` | `--euxfel-python <PATH>` | Python interpreter with `extra_data` installed (auto-detects current env, Maxwell `xfel-current`, EuXFEL Pixi, or `xfel_anaconda3`) |
| `DIOPTAS_EUXFEL_WORKER` | `--euxfel-worker <PATH>` | Explicit path to `euxfel_worker.py` |
| `DIOPTAS_EUXFEL_RUN_CACHE_MAX` | — | Maximum runs in in-memory EuXFEL LRU cache (default `16`, bounded by FD limit) |
| `DIOPTAS_EUXFEL_CACHE_MB` | — | In-memory EuXFEL run cache cap in MB (default `1024`) |
| `DIOPTAS_EUXFEL_DISK_CACHE` / `_DIR` / `_MB` | — | Control personal persistent disk/shm EuXFEL run cache (`0` disables both disk and shared caches; default `4096` MB) |
| `DIOPTAS_EUXFEL_SHARED_CACHE` / `_DIR` / `_MB` | — | Control team-shared proposal cache (`0` disables; auto-resolves `<proposal>/usr/Shared/dioptas-cache`; default `16384` MB) |
| `DIOPTAS_SERVER_PROXY_LAUNCHER` | — | Set to `1` to use `jupyter-server-proxy`'s launcher entry instead of `dioptas-jupyter-labextension` |
| `DIOPTAS_WEB_TRACE` | — | Log per-action processing and transfer timings to stderr |
