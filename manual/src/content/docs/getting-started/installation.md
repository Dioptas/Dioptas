---
title: Installation and first start
description: Install the native Dioptas desktop on macOS, Windows or Linux and start your first session.
---

Dioptas is installed with a native installer. It contains the processing engine and scientific resources. You do not need Python, Node or Rust.

Download the installer for your system from the [Dioptas releases page](https://github.com/Dioptas/Dioptas/releases).

## macOS

Choose the DMG that matches your Mac: **Apple Silicon (arm64)** or **Intel (x64)**. Both need macOS 14 or newer. Open the DMG, drag **Dioptas** to **Applications**, then open it from there. The application is signed and notarized, so the normal first-launch confirmation is all you should see.

## Windows

On 64-bit x86 Windows, run the `-setup.exe` installer and start **Dioptas** from the Start menu. The installer includes the WebView2 runtime installer and the Visual C++ runtime libraries.

Stable Windows releases are Authenticode-signed through SignPath Foundation (prereleases may be unsigned). Even for signed releases, Windows SmartScreen can occasionally warn while a new release builds reputation.

## Linux

Both formats are for 64-bit x86 systems.

**Debian package** (Ubuntu 22.04 or 24.04). Install it through APT so that its GTK and WebKitGTK dependencies are resolved, using the name of the file you downloaded:

```sh
sudo apt install './Dioptas_VERSION_linux_amd64.deb'
```

Start **Dioptas** from the applications menu, or run `dioptas-desktop` in a terminal.

**AppImage** (Ubuntu 24.04 or a compatible system with glibc 2.39 or newer). Make the file executable and run it:

```sh
chmod +x './Dioptas_VERSION_linux_amd64.AppImage'
'./Dioptas_VERSION_linux_amd64.AppImage'
```

The AppImage needs FUSE 2. Where FUSE is unavailable, add `--appimage-extract-and-run`.

## The Python package is the Qt edition

`pip install dioptas` installs the legacy Qt/Python application. It does not install the desktop edition described here, and updating it does not update an installed desktop application. The two editions keep separate settings.

## JupyterLab and JupyterHub

To run Dioptas in a browser tab on a remote server, **JupyterLab**, or a shared **JupyterHub** (launched from JupyterLab's **`+` Launcher** via `jupyter-server-proxy`), install the self-contained `dioptas_jupyter` Linux wheel (`manylinux_2_28_x86_64`) from the [Dioptas releases page](https://github.com/Dioptas/Dioptas/releases):

```sh
pip install dioptas_jupyter-*.whl
# or on a shared JupyterHub without write access to system site-packages:
pip install --user dioptas_jupyter-*.whl
```

Restart your JupyterLab or JupyterHub server (**File → Hub Control Panel → Stop My Server → Start My Server** on JupyterHub), then open the **`+` Launcher** and click **Dioptas**. See [JupyterLab and Web](/Dioptas/manual/guides/jupyterlab/) for hub-wide administrator installs, one-command source builds (`python3 jupyter/install.py`), server file browsing, EuXFEL/Maxwell integration, and security options.

## First start

Dioptas opens in **Calibration** mode with no image loaded.

![Empty Dioptas window in Calibration mode: the image area is empty and the Calibrate tab offers Open image.](../../../assets/screenshots/first-start.jpg)

*The window directly after start. **Open image** is at the top of the Calibrate tab; **Load .poni** and **Enter manually** are at the bottom of the panel.*

From here you can:

- press **Open image** and choose a detector image, then follow [Your first pattern](/Dioptas/manual/getting-started/first-pattern/);
- press **Open project** (the folder icon near the bottom of the left sidebar) to continue saved work;
- switch to another mode with the buttons at the top of the left sidebar.

If an earlier session left an automatic checkpoint, Dioptas asks whether to **Restore** it or **Start fresh**. See [Projects and configurations](/Dioptas/manual/guides/projects-and-configurations/#session-recovery).

## Upgrading

Install the newer package for the same platform: replace the application on macOS, run the newer setup on Windows, install the newer `.deb` or replace the AppImage on Linux. Installed releases can also look for a newer version themselves; see [Settings → General](/Dioptas/manual/reference/settings/#general).

Keep your original project files, and save the first session in a new version under a new name. Dioptas reads current format-2 `.dio` projects. Older project formats have to be opened and exported with a compatible Qt version.
