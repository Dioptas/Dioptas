# Dioptas for JupyterLab

Launch Dioptas from JupyterLab's **`+` Launcher** into its own full browser tab, backed by the native Rust/Dioptrin `dioptas-processor` running on the Jupyter server.

## Quick start (from a Dioptas checkout)

1. Build the frontend, native processor, and `dioptas-web` server:

   ```sh
   npm run build
   npm run backend:prepare
   cargo build -p dioptas-web
   ```

2. Install the JupyterLab proxy entry point into your Jupyter environment:

   ```sh
   pip install -e jupyter/
   ```

3. Start JupyterLab:

   ```sh
   jupyter lab
   ```

   Click **`+`** to open the Launcher and click **Dioptas** — it opens in a full browser tab with server-side file browsing, Next/Previous file stepping, HDF5 frames, Calibration, Mask, Integration, Batch, Map, and SCXRD.

## Standalone web mode (without JupyterLab)

```sh
cargo run -p dioptas-web -- --port 8080
```

Then open the tokenized URL printed by `dioptas-web` (for example `http://127.0.0.1:8080/?token=...`) in your browser.

## Building a self-contained wheel

To bundle `dioptas-web`, `dioptas-processor`, `dist/`, and resources into a single installable wheel:

```sh
npm run build
npm run backend:prepare -- --release
cargo build --release -p dioptas-web
python jupyter/stage_wheel_assets.py --profile release
python -m build --wheel jupyter/
python jupyter/stage_wheel_assets.py --clean
```

## Environment variables (optional)

- `DIOPTAS_WEB_BIN`: explicit path to `dioptas-web`
- `DIOPTAS_WEB_DIST`: explicit path to the built `dist/` directory
- `DIOPTAS_NATIVE_PROCESSOR`: explicit path to `dioptas-processor`
- `DIOPTAS_RESOURCE_DIR`: explicit path to packaged processor resources
- `DIOPTAS_WEB_ROOT`: restrict the server file browser and processor paths to a root directory (unrestricted by default)
- `DIOPTAS_WEB_TOKEN`: explicit access token for TCP mode (auto-generated per launch if unset)
- `DIOPTAS_WEB_ALLOWED_HOSTS`: comma-separated extra allowed proxy hostnames for TCP mode

Binary WebSocket frames larger than 64 KiB are automatically compressed with raw DEFLATE when the browser supports `DecompressionStream("deflate-raw")`.
