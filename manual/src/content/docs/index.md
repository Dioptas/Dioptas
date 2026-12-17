---
title: Dioptas manual
description: Calibrate a detector, mask an image, integrate powder patterns and explore series and maps in Dioptas.
---

Dioptas is a desktop application for two-dimensional X-ray diffraction images. You calibrate the detector geometry with a standard, mask the pixels that should not count, and integrate images into one-dimensional patterns and cakes. Phase references, overlays, image series and scan maps are built around that pattern. All processing runs on your computer; no image or project is uploaded.

This manual describes the Dioptas 0.15 Rust desktop edition and subsequent `develop` capabilities (marked where they were added after the 0.15.0 release). If you used the Qt edition, the modes, terminology and file formats will be familiar.

![Integration mode with the CeO2 example: mode bar on the left, detector image, task tabs at upper right and the integrated pattern below them.](../../assets/screenshots/workspace.jpg)

*Integration mode with the CeO₂ example image and its calibration. Modes are on the left, the task controls on the right, and one footer line reports positions and messages.*

## Choose a starting point

| You want to… | Read… |
| --- | --- |
| Install Dioptas and open it for the first time | [Installation and first start](/Dioptas/manual/getting-started/installation/) |
| Find the modes, the footer readout and the plot gestures | [The workspace](/Dioptas/manual/getting-started/workspace/) |
| Go from a calibrant image to an integrated pattern | [Your first pattern](/Dioptas/manual/getting-started/first-pattern/) |
| Determine or load the detector geometry | [Calibration](/Dioptas/manual/guides/calibration/) |
| Correct fiber-optic tapers, panel bow or tiled-module offsets | [Detector distortion correction](/Dioptas/manual/guides/distortion-correction/) |
| Exclude the beam stop, gaps and bad pixels | [Mask](/Dioptas/manual/guides/mask/) |
| Load images, browse files and save patterns | [Image and files](/Dioptas/manual/integration/image/) and [Pattern](/Dioptas/manual/integration/pattern/) |
| Remove a background or correct intensities (including sample fluorescence) | [Background](/Dioptas/manual/integration/background/) and [Corrections](/Dioptas/manual/integration/corrections/) |
| Compare patterns or mark expected reflections | [Overlays](/Dioptas/manual/integration/overlays/) and [Phases](/Dioptas/manual/integration/phases/) |
| Integrate many images at once | [Batch](/Dioptas/manual/guides/batch/) |
| Turn a scan into a map | [Map](/Dioptas/manual/guides/map/) |
| Stream live detector frames over ZeroMQ (Karabo Bridge / Metro, `develop`) | [Live ZeroMQ streaming](/Dioptas/manual/guides/live-streaming/) |
| Run Dioptas in a browser or JupyterLab (including EuXFEL runs and Glassure bridge) | [JupyterLab and Web](/Dioptas/manual/guides/jupyterlab/) |
| Save your work or combine several detectors | [Projects and configurations](/Dioptas/manual/guides/projects-and-configurations/) |
| Add a button for your own script | [Custom actions](/Dioptas/manual/guides/custom-actions/) |
| Look up a preference or a key | [Settings](/Dioptas/manual/reference/settings/) and [Shortcuts](/Dioptas/manual/reference/shortcuts/) |

## The four modes

| Mode | Sidebar label | What it is for |
| --- | --- | --- |
| **Calibration** | Calib | Detector setup, automatic or manual ring calibration, distortion correction and validation |
| **Mask** | Mask | Drawing, thresholds, radial ranges and automatic dynamic masks |
| **Integration** | Int | Image, cake and pattern with files, live streams, background, corrections, overlays and phases |
| **Map** | Map | A scan arranged on a grid, with layers defined on the pattern |

All four modes share the same image, calibration and mask.

## About the screenshots

Every screenshot shows the real application, driven through its own controls. Most use the CeO₂ calibrant image recorded on a Pilatus 1M detector (`tests/data/CeO2_Pilatus1M.tif` in the source repository). The Detector distortion correction page uses synthetic Eiger2 CdTe 9M exposures, and the Batch and Map pages use nine images from a small Fe₃O₄ scan. Captions say which. Dioptas has one dark appearance, so the screenshots are the same in the manual's light and dark themes. Click a screenshot to enlarge it.

## Scope of this edition

This manual describes the Dioptas 0.15 native desktop edition and current `develop` features (capabilities added after the 0.15.0 installers, such as live ZeroMQ streaming, are noted explicitly). It is not a statement that every legacy Qt feature or detector format is covered; the release notes that accompany each download list the tested scope.
