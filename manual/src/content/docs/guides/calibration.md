---
title: Calibration
description: Set up the detector, pick calibrant rings, fit the geometry, validate it and save a .poni file.
---

Calibration determines the detector geometry: sample-to-detector distance, the point of normal incidence (PONI) and the detector rotations. Everything in Integration and Map depends on it.

There are three ways to get a geometry:

- **Auto-calibrate** from a calibrant image in the **Calibrate** tab, or pick rings and fit manually across **Calibrate → Validate → Manual**;
- **Load .poni**, to reuse a saved calibration;
- **Enter manually**, to type a known geometry in a standalone dialog.

**Load .poni**, **Enter manually**, **Reset calibration**, and **Save .poni** stay available at the bottom of the task panel. For a complete worked example see [Your first pattern](/Dioptas/manual/getting-started/first-pattern/).

## Calibrate: setup, orientation and auto-calibration

Open a calibrant image in the **Calibrate** tab. When an uncalibrated session opens a new image path, Dioptas auto-detects known calibrants from the filename when possible; you can also choose any built-in calibrant or load a custom `.D` or `.cif` file. If several known detectors match the image dimensions, a hint below **Calibrant** lists the matching detectors.

| Control | Purpose |
| --- | --- |
| **Open image**, ← → | Open a calibrant image; the arrows step to the previous or next file |
| **Detector**, **Pixel width · µm**, **Pixel height · µm** | Choose a known detector or **Custom** pixel dimensions in µm |
| **Calibrant**, folder button | Select a built-in calibrant or load a custom `.D` or `.cif` file |
| **Wavelength · Å**, **Fit**, **Energy · keV** | Set X-ray wavelength or coupled energy (editing either updates the other). Tick **Fit** to refine wavelength during calibration; leave it unchecked to hold wavelength fixed |
| **Distance · mm**, **Polarization** | Set the approximate starting distance and beam polarization factor (`−1` to `1`) |
| **Orientation** | **Rotate image −90°**, **Rotate image +90°**, **Flip image horizontally**, **Flip image vertically**, and **Reset image transformations** |
| **Detector & distortion files** | Expand to load or **Reset** a NeXus **Detector file** (`.h5` / `.nxs`) or **Distortion spline** (`.spline`) before calibrating |
| **Use mask**, **Transparent**, load icon | Apply the mask during calibration, draw it semi-transparently, or load a mask file (also available in **Validate** and **Manual → Parameters**) |
| **Auto-calibrate** | Automatically detect and match calibrant rings and refine the active free geometry parameters (with live progress and cancellation) |
| **Refine** *(when calibrated)* | Refine the current geometry directly against the image without re-picking rings |

Check the pixel size and wavelength before running **Auto-calibrate**. A wrong pixel size does not stop the fit; it gives a wrong distance. **Auto-calibrate** respects the active free-parameter checkboxes (wavelength stays fixed unless **Fit** is ticked, and Rotation 3 is fitted separately). When wavelength is held fixed and appears inconsistent with the rings, Dioptas can report a wavelength-mismatch hint after calibration.

The readout and the peak table count image rows downward from the top.

## Validate: inspect fit, edit geometry, rot3 and detector distortion

![Calibration mode, Validate tab with image, cake, pattern and the fitted geometry.](../../../assets/screenshots/calibration-validate.jpg)

*Validation of the CeO₂ fit. The numbered lines are the calibrant reflections.*

**Validate** shows the image with the ring overlay, the cake and the integrated pattern together, with a draggable divider between the validation images and the pattern. Look for:

- rings that lie on the calibrant lines all the way around the image;
- straight, vertical lines in the cake. Wavy lines mean the center, tilt or detector distortion is off;
- the summary at the top of the panel: number of points and rings, free parameters, and the RMS deviation in 2θ.

**Calibrant lines** and **Numbers** above the image switch the overlay and its ring numbers. Changing **Calibrant** in this tab keeps the current geometry intact while updating the active calibrant reference for the session and clearing the previous peak RMS. If a wavelength mismatch is detected, the diagnostic banner offers one-click **Refit at … Å**, **Fit wavelength**, and **Adjust setup** actions.

The fitted geometry is displayed in editable **pyFAI** and **Fit2D** tabs (edit one convention at a time, then press **Apply geometry** or **Reset geometry draft**). **Enter manually** at the bottom of the panel opens a standalone geometry dialog for typing a geometry directly; closing the dialog without applying discards unapplied edits. **Auto-calibrate** and **Refine** remain available at the bottom of **Validate**.

Additional tools in **Validate**:

- **Fit Rotation 3 (polarization)**: estimates the polarization plane rotation `rot3` from azimuthal intensity variation when the polarization magnitude satisfies $|P| \ge 0.05$, reporting the fitted angle, estimated uncertainty, and whether rings or diffuse background supplied the estimate. Also available in **Manual → Parameters**.
- **Distortion correction…**: opens the spatial detector distortion dialog described below.

## Detector distortion correction

If the cake lines still show small, systematic waves or step offsets across panel seams after a good rigid-plane calibration, the physical detector may have geometric distortion (for example, a fiber-optic taper, out-of-plane panel bow, or module-to-module misalignment on a tiled detector). Open **Validate → Distortion correction…** to fit, inspect, apply and export a distortion field.

For a complete guide—including why multiple shifted beam-center positions decouple in-plane shifts, per-module rotations, and out-of-plane steps, plus a worked multi-exposure **Eiger2 CdTe 9M** walkthrough—see [Detector distortion correction](/Dioptas/manual/guides/distortion-correction/).

### Models and multi-configuration fitting

| Model | Best for | Dialog export button |
| --- | --- | --- |
| **Smooth B-spline (.spline)** | General-purpose smooth 2D in-plane displacement fields — fiber-optic tapers (MAR CCD, Rayonix) or unknown smooth distortions | **Save .spline** |
| **Radial optical / taper (.spline)** | Low-parameter radial pincushion/barrel distortion on CCD or image-plate tapers, especially from a single exposure | **Save .spline** |
| **Detector bow Δz (.h5)** | Smooth out-of-plane panel curvature (Δz) on large flat-panel detectors (PerkinElmer, Varex, Dexela) | **Save .h5** |
| **Per-module rigid offsets (.h5)** | Independent rigid tile shifts, optional in-plane rotations, and optional Δz for tiled pixel detectors (Pilatus, Eiger, Jungfrau). Known module dimensions and gaps are filled in automatically or via **Auto-detect modules from image** | **Save .h5** |

A single calibrated exposure is often enough for **Radial optical / taper (.spline)** or **Smooth B-spline (.spline)**. For **Detector bow Δz (.h5)** or **Per-module rigid offsets (.h5)**, calibrate exposures at two or more shifted beam-center positions (or detector distances) using **Configurations** (**Shift + C**), select them under **Exposures (configurations)**, click **Estimate distortion**, and then **Apply to configuration** (or **Apply to N configs**) or **Save .h5** / **Save .spline**.

## Manual: peak picking and parameter refinement

Switch to **Manual** (or press **P** outside Mask mode when an image and valid setup are loaded) for manual ring picking under **Peaks** and custom starting values and constraints under **Parameters**:

| Control | Sub-tab | Purpose |
| --- | --- | --- |
| **Ring**, **Auto advance**, **Pick peaks** | Top strip (both) | Choose the active ring number (the dropdown lists already-picked point counts), auto-advance after each click, and toggle peak picking |
| **Automatic peak search**, **Single peak search**, **Search size** | **Peaks** | Follow a ring automatically from one click, or find a single local peak within **Search size** pixels |
| **RING SELECTIONS** table | **Peaks** | Inspect, reassign ring numbers, load/save JSON peak files, delete selected rows (**Delete**/**Backspace**), or clear all peaks |
| **Parameter** / **Start value** / **Fit** | **Parameters** | Set starting values and choose which parameters are refined vs. held fixed (**Rotation 3** has no **Fit** checkbox; use **Fit Rotation 3 (polarization)** below it) |
| **Automatic refinement** | Bottom (both) | When ticked, **Calibrate** automatically finds additional rings and refines the fit after the initial solve |
| **Calibrate**, **Refine** | Bottom (both) | **Calibrate** restarts fitting from the **Start value** fields; **Refine** refines from the current geometry using the picked peaks |

![Calibration mode, Manual Parameters tab before fitting, showing Start value fields and Fit checkboxes.](../../../assets/screenshots/calibration-fit-start.jpg)

*Manual → **Parameters** before fitting: set starting values and choose which parameters are refined with the **Fit** checkboxes.*

Progress is shown while calibration or refinement runs, and it can be cancelled.

## Save and load

**Save .poni** writes the current geometry as a pyFAI `.poni` file. When a calibrant is selected or recognized, it is recorded in the `.poni` header along with any image rotation/flip orientation; when an image is open, plain-pixel calibrations are saved so pyFAI reads them on the raw image orientation. If an active detector definition or distortion model requires an external asset, **Save .poni** writes a companion `.nxs` (detector) or `.spline` (distortion) file beside the `.poni` — keep companion files together with the `.poni`.

**Load .poni** reads a `.poni` file, prioritizing recorded calibrant metadata over filename detection (if a recorded calibrant is unavailable, the current calibrant is retained with a notice) and restoring saved image orientation. The circular-arrow icon beside **Load .poni** is **Reset calibration**: it clears the calibration and detector setup and keeps the image.

## Changing the detector or image size

Dioptas checks image dimensions against the calibration.

- Without a calibration, opening an image of a different size shows the old and new size and asks before opening.
- With a calibration, a size change asks you to choose. **Open and reset calibration** clears the geometry, pixel setup, picked peaks, mask and image corrections, and keeps your phases, overlays and the current tab. Where the geometry accepts the new size, **Open with current calibration** keeps it.
- Loading a `.poni` that does not fit the current image offers **Load calibration and clear image**. Open the matching image afterwards.
- **Cancel** or Escape leaves everything as it was.

Images of the same size keep the calibration. Two different detectors with identical dimensions cannot be told apart this way, so use **Reset calibration** or load the right `.poni` when you change detectors.
