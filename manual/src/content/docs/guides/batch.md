---
title: Batch
description: Integrate a series of images at once and inspect it as a 2D overview, a 3D surface or a waterfall.
---

Batch integrates many images in one step and shows the resulting patterns together, one row per frame. It is the quickest way to see what changes along a compression run, a heating ramp or a time series.

## Loading a series

There are two ways to load a series into Batch:

- **Multiple image files**: in **Integration → Image**, set **Batch mode** to **Integrate**, press **Load image…** and select two or more files. The images are integrated with the current calibration, mask and corrections, and the Batch window opens.
- **Single multi-frame file or saved processed HDF5 series**: selecting a single multi-frame file from **Integration → Image → Load image…** opens it in Integration for frame stepping. To load a multi-frame file directly as a Batch series (or reopen a saved processed HDF5/NXS series), open **Batch…** and press the load button (**Load raw/proc data**) at the top left of the Batch window.

![Batch window with a 2D overview of nine frames.](../../../assets/screenshots/batch-window.jpg)

*The Batch window with nine frames in the 2D view. The orange line marks the selected frame. These frames come from a small Fe₃O₄ scan and were integrated with the CeO₂ example calibration to illustrate the view.*

## The Batch window

Top row, from the left: load raw or processed data, step to the previous or next **folder**, and save. On the right are the views and options:

| Control | Purpose |
| --- | --- |
| **Files** | The list of frames |
| **2D** | Overview image: radial axis horizontal, frame number vertical, intensity as color |
| **3D** | Interactive 3D surface view with camera orientation presets, normalization, surface appearance, phase guides, radial bounds and display resolution controls |
| Phases icon | Show the loaded [phases](/Dioptas/manual/integration/phases/) on the overview |
| **Waterfall** | Enable waterfall selection on the 2D overview: drag a radial/frame rectangle to send stacked overlays to the pattern plot (use **Step** to set the row stride, or press **Esc** to cancel) |
| **Send batch to Glassure** *(Web / JupyterLab)* | Transfer the integrated series directly to Glassure — see [JupyterLab and Web](/Dioptas/manual/guides/jupyterlab/#glassure-live-data-bridge) |
| Options icon | Normalization, range and **Batch background** extraction settings |
| Dock icon | Dock Batch below the image in the main window |

The overview has its own histogram and color settings, and unit and scale buttons (**2θ**, **Q**, **d**, **Log**, **√**) at the right.

### Batch background

**Original** and **Subtract bg** below the plot switch between the integrated patterns and background-subtracted ones. **Subtract bg** stays disabled until a batch background is available (changes to Integration's pattern background update the batch automatically, or open the Options panel to extract a separate batch background with **Smooth width**, **Iterations**, **Polynomial order**, **Apply background settings**, and **Extract background**; if you edit parameters after extraction, a status note prompts you to extract again).

At the bottom, the slider and the arrows select a frame; **Start**, **Stop** and **Step** limit which frames are used.

## Batch and Integration are linked

Selecting a frame, by clicking a row of the overview, with the slider or with ↑ / ↓, updates Integration's image, cake and pattern to that frame. Hovering reports frame, intensity and radial position in the footer. A click also sets the shared green radial marker, so a feature can be followed from the overview to the pattern and the detector image.

## Docked Batch

**Dock batch** places the series below the detector image.

![Integration mode with Batch docked below the detector image.](../../../assets/screenshots/batch-docked.jpg)

*Batch docked in Integration. The **Batch…** button in the Image tab is orange while Batch is open.*

The dock's header shows the frame position and has buttons to collapse it, detach it into a window again, or close it. Drag the divider above it to change its height. In the dock, the unit and scale follow the main pattern's buttons.

Closing Batch does not discard the series. **Batch…** in the Image tab brings it back. Whether Batch was open, docked or collapsed is remembered for the next start; the data themselves come back when you open a saved project.

## Saving

The save icon opens **Save batch data** with seven export formats:

- **Processed HDF5 / NXS** — saves the full integrated series so it can be reloaded later in Batch without the original detector images.
- **Single-file CSV** — exports all frames to one CSV file.
- **Per-frame XY**, **Per-frame CHI**, **Per-frame DAT**, and **Per-frame GSAS FXYE (counting errors)** — writes one numbered pattern file per frame (`<basename>_000.<ext>`, …).
- **Active Batch view PNG** — saves an image of the open 2D or 3D Batch plot.

**Save project** in the main window keeps the series too.
