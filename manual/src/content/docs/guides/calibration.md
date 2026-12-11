---
title: Calibration
description: Set up the detector, pick calibrant rings, fit the geometry, validate it and save a .poni file.
---

Calibration determines the detector geometry: sample-to-detector distance, the point of normal incidence (PONI) and the detector rotations. Everything in Integration and Map depends on it.

There are three ways to get a geometry:

- **auto-calibrate** or **fit it** from a calibrant image across the three tabs **Calibrate → Validate → Manual**;
- **Load .poni**, to reuse a saved calibration;
- **Enter manually**, to type a known geometry.

**Load .poni**, **Enter manually** and **Save .poni** are available at the bottom of the task panel. For a complete worked example see [Your first pattern](/Dioptas/manual/getting-started/first-pattern/).

## Calibrate: zero-interaction setup and auto-calibration

Open a calibrant image in the **Calibrate** tab. Dioptas auto-detects known calibrants from the filename when possible, supports built-in and custom `.D` or `.cif` calibrants, and runs single-step **Auto calibrate** with live progress, matched ring peaks, and wavelength-mismatch diagnostics.

| Control | Purpose |
| --- | --- |
| **Open image**, ← → | Open a calibrant image; the arrows step to the previous or next file |
| **Calibrant**, folder button | Select a built-in calibrant or load a custom `.D` or `.cif` file |
| **Detector**, **Pixel width / height** | Choose a known detector or **Custom** pixel size in µm |
| **Wavelength / Energy**, **Distance** | Set the X-ray wavelength (or energy in keV) and approximate starting distance |
| **Auto-calibrate** | Automatically find rings, identify indices and refine the full geometry across all visible detector rings in one step |

Check the pixel size and wavelength before running **Auto-calibrate**. A wrong pixel size does not stop the fit; it gives a wrong distance. If the wavelength is off, Dioptas reports a wavelength-mismatch diagnostic after calibration.

In the **Calibrate** tab, you can also expand **Detector & distortion files** to load or reset a saved NeXus `.h5` **Detector file** or `.spline` **Distortion spline** before calibrating.

The readout and the peak table count image rows downward from the top.

## Validate: inspect fit, rot3 and detector distortion

![Calibration mode, Validate tab with image, cake, pattern and the fitted geometry.](../../../assets/screenshots/calibration-validate.jpg)

*Validation of the CeO₂ fit. The numbered lines are the calibrant reflections.*

**Validate** shows the image with the ring overlay, the cake and the integrated pattern together, with a draggable divider between the validation images and the pattern. Look for:

- rings that lie on the calibrant lines all the way around the image;
- straight, vertical lines in the cake. Wavy lines mean the center, tilt or detector distortion is off;
- the summary at the top of the panel: number of points and rings, free parameters, and the RMS deviation in 2θ.

**Calibrant lines** and **Numbers** above the image switch the overlay and its ring numbers. **Calibrant** in this tab changes the reference used for validation only; it does not change the geometry.

Additional tools in **Validate**:

- **Fit Rotation 3 (polarization)**: estimates the polarization plane rotation `rot3` from azimuthal intensity variation when a non-zero polarization factor is set.
- **Distortion correction…**: opens the spatial detector distortion dialog described below.

The geometry is listed in two conventions, **pyFAI** and **Fit2D**. Values can be edited directly via **Enter manually**.

## Detector distortion correction

If the cake lines still show small, systematic waves or step offsets across panel seams after a good rigid-plane calibration, the physical detector may have geometric distortion (for example, a fiber-optic taper, out-of-plane panel bow, or module-to-module misalignment on a tiled detector). Open **Validate → Distortion correction…** to fit, inspect, apply and export a distortion field.

For a complete guide—including why multiple shifted beam-center positions decouple in-plane shifts, per-module rotations, and out-of-plane steps, plus a worked multi-exposure **Eiger2 CdTe 9M** walkthrough—see [Detector distortion correction](/Dioptas/manual/guides/distortion-correction/).

### Models and multi-configuration fitting

| Model | Best for | Export format |
| --- | --- | --- |
| **Smooth B-spline (.spline)** | General-purpose smooth 2D in-plane displacement fields — fiber-optic tapers (MAR CCD, Rayonix) or unknown smooth distortions | Fit2D / pyFAI `.spline` or NeXus `.h5` |
| **Radial optical / taper (.spline)** | Low-parameter radial pincushion/barrel distortion on CCD or image-plate tapers, especially from a single exposure | Fit2D / pyFAI `.spline` or NeXus `.h5` |
| **Detector bow Δz (.h5)** | Smooth out-of-plane panel curvature (Δz) on large flat-panel detectors (PerkinElmer, Varex, Dexela) | NeXus `.h5` |
| **Per-module rigid offsets (.h5)** | Independent rigid tile shifts, optional in-plane rotations, and optional Δz for tiled pixel detectors (Pilatus, Eiger, Jungfrau). Known module dimensions and gaps are filled in automatically or via **Auto-detect modules from image** | NeXus `.h5` |

A single calibrated exposure is often enough for **Radial optical / taper (.spline)** or **Smooth B-spline (.spline)**. For **Detector bow Δz (.h5)** or **Per-module rigid offsets (.h5)**, calibrate exposures at two or more shifted beam-center positions (or detector distances) using **Configurations** (**Shift + C**), select them under **Exposures (configurations)**, click **Estimate distortion**, and then **Apply** or **Save .h5** / **Save .spline**.

## Manual: peak picking, refinement and image setup

Switch to **Manual** (or press **P** anywhere in the workspace) for manual ring picking, custom parameter refinement, image rotations/flips, detector/distortion files, and mask toggles:

| Control | Purpose |
| --- | --- |
| **Ring**, **Auto advance**, **Pick peaks** | Choose the ring number for manual clicks, auto-advance after each selection, and toggle peak picking |
| **Automatic / Single peak search** | Follow a ring automatically from a click, or find the single local peak within **Search size** pixels |
| **Ring selections** table | Inspect, reassign, load/save JSON peaks, delete selected rows (**Delete**/**Backspace**), or clear all peaks |
| **Starting values & Fit checkboxes** | Set starting values and choose which geometry parameters are refined vs. fixed, then run **Calibrate** or **Refine** |
| **Rotate −90° / +90°**, **Flip horizontal / vertical**, **Reset transformations** | Orient the image consistently for calibration and integration |
| **Use mask**, **Transparent**, load icon | Apply the mask in Calibration, display it semi-transparently, or load a mask file |

Progress is shown while calibration or refinement runs, and it can be cancelled.

## Save and load

**Save .poni** writes the current geometry as a pyFAI `.poni` file. **Load .poni** reads one. The small circular-arrow icon beside **Load .poni** is **Reset calibration**: it clears the calibration and detector setup and keeps the image.

## Changing the detector or image size

Dioptas checks image dimensions against the calibration.

- Without a calibration, opening an image of a different size shows the old and new size and asks before opening.
- With a calibration, a size change asks you to choose. **Open and reset calibration** clears the geometry, pixel setup, picked peaks, mask and image corrections, and keeps your phases, overlays and the current tab. Where the geometry accepts the new size, **Open with current calibration** keeps it.
- Loading a `.poni` that does not fit the current image offers **Load calibration and clear image**. Open the matching image afterwards.
- **Cancel** or Escape leaves everything as it was.

Images of the same size keep the calibration. Two different detectors with identical dimensions cannot be told apart this way, so use **Reset calibration** or load the right `.poni` when you change detectors.
