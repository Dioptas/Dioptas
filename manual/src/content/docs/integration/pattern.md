---
title: Pattern
description: Read, display, save and export the integrated pattern, and inspect spottiness.
---

The pattern plot shows the integration of the current image. Its controls are in three places: the row above the plot, the column of buttons at its right edge, and the **Pattern** tab.

## Above the plot

| Control | Purpose |
| --- | --- |
| Save icon | Save the pattern as a data file |
| Figure icon | Open **Export pattern figure** |
| **As Overlay** | Keep the current pattern (or the combined pattern when **Combine patterns** is active) as an [overlay](/Dioptas/manual/integration/overlays/) |
| Background icon | Use the current pattern as the background (**As Bkg**) |
| **Glassure** *(Web / JupyterLab)* | Send the pattern (sample, background, or unsubtracted sample + background) to Glassure, toggle **Auto-sync to Glassure** (button reads **Glassure · Live** while active), or enable **Include background in Auto-sync** — combined EuXFEL patterns are named by shared run number. See [JupyterLab and Web](/Dioptas/manual/guides/jupyterlab/#glassure-live-data-bridge) |
| Calibration name, right | The loaded calibration. Click it to load another `.poni` |

## Beside the plot

| Button | Purpose |
| --- | --- |
| **2θ**, **Q**, **d** | Radial unit of the x-axis. The cake follows 2θ and Q |
| **Log**, **√** | Logarithmic or square-root intensity axis |
| **bg** | Subtract the automatic [pattern background](/Dioptas/manual/integration/background/) |
| **I** | Inspect that background instead of subtracting it |
| **\|** | Show or hide [phase](/Dioptas/manual/integration/phases/) reflection markers |
| **AA** | Antialias the pattern line |
| **A** | Automatically fit the plot range when the data change |

The two icons below the y-axis choose rectangle zoom or X-range zoom. The legend names the pattern and any overlays; when focused it can be moved with the arrow keys.

Hovering reports the position in 2θ, Q and d together, with the pointer's y value separate from the curve intensity. A click sets the shared green **Click** position.

## The Pattern tab

![Integration mode, Pattern tab.](../../../assets/screenshots/integration-pattern.jpg)

*The Pattern tab: file browser at the top, automatic saving below it, and Spottiness.*

The upper part is a file browser for **pattern files**, laid out like the one for images: **Load pattern…**, previous/next arrows with **Step**, **Browse by**, the filename and **Folder…**. Loading a pattern file displays it in the pattern plot.

### Saving every pattern automatically

Tick **Autocreate** to write a pattern file each time an image is integrated (if no pattern output folder is set yet, Dioptas prompts you to choose one). Choose one or more formats: **.xy**, **.xye**, **.chi**, **.dat** and **.fxye**. Files go to the pattern folder shown in this tab.

Together with **Autoprocess** in the Image tab, this integrates and saves a running measurement without further input.

### Spottiness

**Show Spottiness** adds a second curve below the pattern showing the **population azimuthal standard deviation** of the corrected image around each ring (separate from Poisson counting errors and unaffected by pattern background subtraction). Tick **Relative (std / mean)** to switch to the relative spread (standard deviation divided by mean). Smooth powder rings give low values; coarse grains and single-crystal spots give high ones. Use the download icon (**Save Spottiness…**) to export a CSV, and the help icon (**About Spottiness**) for a short summary. Spottiness requires an integrated detector image and is unavailable for imported patterns or combined multi-detector patterns.

## Exporting a figure

The figure icon opens a dialog that turns the current plot into a publication figure, with a live preview.

![Export pattern figure dialog with a white-page preview of the pattern and phase markers.](../../../assets/screenshots/pattern-figure.jpg)

*The figure dialog. The gold and platinum tick rows are the two phase references loaded for the [Phases](/Dioptas/manual/integration/phases/) page.*

Its tabs are **Layout** (figure size from journal presets or in millimetres, title, font, background and PNG resolution), **Axes** (explicit axis ranges, labels and intensity scales), **Curves** (visibility, color, line style and drawing order), and **Phases** (tick placement, ordering and legend controls). A set of choices can be stored with **Save current style…** and applied again later. **Format** selects SVG or PNG, and **Save figure** writes the file. The figure settings are remembered on your computer; the data are not changed.

## Integration options

The number of radial bins, the integration method, azimuth limits and the correction switches are in [Settings → Integration](/Dioptas/manual/reference/settings/#integration).
