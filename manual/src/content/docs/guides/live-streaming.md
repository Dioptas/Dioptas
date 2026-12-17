---
title: Live ZeroMQ streaming
description: Stream live detector frames from Karabo Bridge or Metro ZeroMQ endpoints, scrub a ring buffer, capture live darks and combine live detectors.
---

:::note[Development feature]
Pure-Rust live ZeroMQ streaming was added on `develop` after the `0.15.0` release installers. It is available when building from `develop` and will be included in the next release.
:::

Dioptas can receive live detector frames directly over ZeroMQ without intermediate files, buffering incoming trains in memory and integrating the displayed shot for live monitoring. Both **Karabo Bridge (ZMQ)** and **Metro (metropc ZMQ)** protocols are supported in the native desktop application and in JupyterLab/Web mode.

Because the interface polls the receiver roughly every 200 ms and selects the newest eligible buffered train per source (while older trains can be evicted when the ring buffer fills), intermediate shots may not be displayed or integrated. Treat live streaming as a live monitoring and inspection tool rather than a guaranteed every-shot archival pipeline.

## Enable the Stream trigger

Live streaming controls are opt-in so ordinary file-based sessions stay uncluttered:

1. Open **Settings → General**.
2. Under **Live ZeroMQ streaming**, switch **Show live stream control** on.
3. Return to **Integration → Image**. A **Stream…** button now appears beside **Folder…**.

Once a stream is active, or when a project contains a saved stream preset, **Stream…** and the live status strip stay visible even if the Settings switch is off.

![Live ZeroMQ Stream connection dialog with protocol, endpoint, socket type, multi-pulse reduction and ring buffer settings.](../../../assets/screenshots/live-stream-dialog.jpg)

*The **Live ZeroMQ Stream** dialog, opened from **Integration → Image → Stream…**.*

## Connect to a stream

Press **Stream…** to open the **Live ZeroMQ Stream** dialog:

| Control | Purpose |
| --- | --- |
| **Protocol** | Choose **Karabo Bridge (ZMQ)** or **Metro (metropc ZMQ)** |
| **Endpoint** / **Endpoints** | Enter a ZeroMQ endpoint such as `tcp://host:4545`. Use **Add endpoint** to connect up to 8 endpoints simultaneously, or pick a previous address from **Recent…** |
| **Socket type** | For Karabo Bridge, choose **REQ (Karabo Bridge default)**, **SUB (PUB/SUB)**, or **PULL (PUSH/PULL)**. Metro always uses **SUB (Metro XPUB/SUB)** |
| **Subscription topic prefix** / **View prefix filter (optional)** | Shown for `SUB` and Metro. Filter incoming messages by topic prefix or Metro view prefix (leave blank for all 2D image views) |
| **Multi-pulse reduction** | Choose how multi-pulse trains are reduced to a 2D image: **First pulse**, **Mean over pulses**, or **Sum over pulses** |
| **Ring buffer max trains** | Maximum number of recent trains kept in memory (`1`–`500`, default `50`) |
| **Ring buffer memory cap (MB)** | Retention memory budget for the ring buffer (`32`–`4096` MB, default `512` MB; a single newest train can exceed the cap so it is never dropped immediately) |

In **Metro** mode, Dioptas subscribes to `index` over XPUB/SUB, discovers 2D image views automatically, and coalesces multi-detector views that share a `train_id`.

Press **Connect** to start discovering detector sources.

## Assign detector sources

After connecting, the dialog switches to **Choose detector sources** and lists every 2D image source seen on the stream together with its dimensions (`width × height`):

- Assign a discovered source to your active configuration (or to each detector configuration when [Configurations](/Dioptas/manual/guides/projects-and-configurations/#configurations) are enabled).
- Choose **Keep current image** for any configuration that should keep its loaded file or EuXFEL run instead of receiving live frames.
- Press **Use sources** to switch the assigned configurations to live updates immediately, or **Buffer only** to keep your current images on screen while incoming shots accumulate in the ring buffer.
- Use **Edit connection** to return to the connection fields, or **Cancel connection** to disconnect and clear.

You can reopen **Stream…** (or click **Choose sources** on the live status strip) at any time to inspect per-configuration train IDs and relative arrival times, change **Active stream source** or **Configuration source mapping**, edit connection parameters, or choose **Disconnect (keep buffer)** / **Disconnect & Clear**.

## Live controls and ring buffer playback

While a stream is active or buffered, a status strip appears in **Integration → Image**. It shows the connection state (`Connecting`, `Discovering`, `Checking saved sources`, `Live`, `Paused`, `Buffering`, `Buffered`, `Reconnecting`, `Disconnected`), the current train ID or sequence number, receipt age, arrival rate in Hz, ring-buffer occupancy (`Buffer N/max · X MB`), active dark status, and multi-detector pairing status.

| Control | Purpose |
| --- | --- |
| **Pause** / **Play** | Freeze the displayed frame while new trains keep buffering in the background, or resume following the latest arrival |
| **Live** / **View buffered** | Switch a background-buffering or disconnected configuration back to the live or latest buffered frame |
| **Both live** | Shown when one detector is viewing a saved file or run while another streams; resumes live playback across streamed detectors together |
| **Link detector playback** | Shown when at least two configurations are mapped to distinct stream sources. Linked playback pauses, plays and steps matched shots together; unlink to inspect individual detectors independently |
| **Capture dark** | Averages up to 10 buffered frames ending with the displayed frame and subtracts the result from live images. Use beam-off frames only |
| **Live dark** | Toggles the loaded live dark (captured from the buffer or loaded from an EuXFEL run) on or off |
| **Clear** | Empties the ring buffer |
| **Stop** / **Close** | **Stop** disconnects the socket while keeping buffered frames for inspection; **Close** discards the buffer and closes the strip |

While paused or viewing buffered trains, use the **Frame** arrows and frame number box in **Integration → Image** to scrub through the buffered shots.

## Combining live detectors

When several streaming configurations belong to the same [Combine group](/Dioptas/manual/guides/projects-and-configurations/#combining-detectors), Dioptas checks that their frames correspond to the same shot before combining:

- All non-Varex detectors must agree on the exact train ID; when a **Varex** detector is present, its train ID may differ by up to $\pm 2$ within a total spread of at most 2 train IDs across the matched group.
- While detectors are waiting for a matching shot, **Combine patterns**, **Combined cake** and **Auto match** show **Waiting**, while individual detector images stay inspectable.
- To combine a static file configuration with live shots in the same group, select **Allow fixed reference** (relabels to **Fixed reference · On** when active) in the configuration toolbar. Changing the file, stream source or group clears that choice.

## Saved stream presets in projects

Saving a `.dio` project records the stream endpoint, protocol, buffer settings and per-configuration source mapping as a preset. Reopening the project keeps your saved images on screen and shows **Saved stream · Offline** in **Integration → Image** with one-click **Reconnect** (checks saved sources before switching to Live) and, when saved source assignments exist, **Buffer only**. Open **Stream…** and click **Remove preset** to exclude the connection settings from the next project save.

When running on EuXFEL Maxwell in JupyterLab/Web mode, live ZeroMQ streams coordinate directly with saved EuXFEL runs and dark references. See [JupyterLab and Web](/Dioptas/manual/guides/jupyterlab/#dark-correction-when-switching-between-runs-and-live).
