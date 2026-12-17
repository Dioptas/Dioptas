---
title: Your first pattern
description: Calibrate a CeO2 diffraction image, check the result and integrate the image.
---

This walk-through goes from a calibrant image to an integrated pattern, using a CeO₂ Pilatus 1M image (`CeO2_Pilatus1M.tif`, available in the repository's `tests/data/` directory) as an example. For your own data, use an image of your calibrant and the values of your experiment.

The values needed for this image are:

| Quantity | Value |
| --- | --- |
| Calibrant | CeO₂ |
| Wavelength | 0.4066 Å |
| Pixel size | 172 × 172 µm (Pilatus 1M) |
| Starting distance | about 200 mm |

## 1. Open the image and check the setup

In **Calibration → Calibrate**, press **Open image** and choose the file. When an uncalibrated session opens a new file, Dioptas auto-detects known calibrants from the filename when possible (otherwise select **CeO2** under **Calibrant**). Set **Pixel width · µm** and **Pixel height · µm** to `172` (or choose **Pilatus 1M** from **Detector**), and enter **Wavelength · Å** (`0.4066`) and approximate **Distance · mm** (`200`). A wrong pixel size still gives a fit, but with a wrong distance, so check it before calibrating.

![Calibration mode with the CeO2 image and 172 µm pixel size.](../../../assets/screenshots/calibration-image.jpg)

*The calibrant image with the pixel size entered. Edits apply when you press Enter or leave the field.*

## 2. Auto-calibrate (or pick rings manually)

Press **Auto-calibrate** in the **Calibrate** tab. Dioptas automatically detects and matches calibrant rings and refines the active geometry parameters in one step.

If you prefer manual picking (or for difficult/partial patterns), open the **Manual** tab, switch **Pick peaks** on (or press **P**), and click once on the innermost ring. With **Automatic peak search** and **Auto advance** on, click the next few rings in order and press **Calibrate** (available at the bottom of both **Manual → Peaks** and **Manual → Parameters**, with **Automatic refinement** on by default to extend the fit across additional rings).

![Calibration mode with rings picked and listed in the table.](../../../assets/screenshots/calibration-peaks.jpg)

*Manual picking: four rings picked with one click each. The table lists the ring number, the number of peaks and the position of each selection.*

![Calibration mode after calibration, with ring overlays on the image.](../../../assets/screenshots/calibration-fit.jpg)

*After calibration: calibrant rings are drawn over the image and the fitted values replace the start values.*

## 3. Validate

Open **Validate**. The image, the cake and the pattern are shown together with the calibrant positions. In a good calibration the rings lie on the calibrant lines, and the lines in the cake are straight and vertical.

![Calibration mode, Validate tab: image with ring overlay, cake with straight vertical lines, pattern with numbered calibrant positions and the fitted geometry.](../../../assets/screenshots/calibration-validate.jpg)

*The manual-picking fit with **Automatic refinement** enabled: 1008 points on 16 rings, 5 free parameters, RMS Δ2θ 0.0063°, distance 208.68 mm.*

Press **Save .poni** to keep the calibration as a file.

## 4. Integrate

Switch to **Integration**. The image is integrated with the new calibration and the pattern appears below the task tabs.

![Integration mode with the integrated CeO2 pattern.](../../../assets/screenshots/workspace.jpg)

*The integrated pattern in Integration mode.*

From here:

- mask the beam stop and its holder in [Mask](/Dioptas/manual/guides/mask/); the pattern updates when you return;
- save the pattern with the save icon above the pattern, or let Dioptas write a file for every image with **Autocreate** in the [Pattern tab](/Dioptas/manual/integration/pattern/);
- load the images of your sample with **Load image…**; they are integrated with the same calibration;
- save everything as a project with **Save project** in the left sidebar.
