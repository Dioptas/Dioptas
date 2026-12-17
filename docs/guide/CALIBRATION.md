# Calibration workflow

> Moved from the former desktop README (now `DEVELOPMENT.md`). Source paths and commands are relative to the repository root.

## Calibrate first

1. Open a calibrant image in **Calibrate** (for example `tests/data/CeO2_Pilatus1M.tif`).
2. In **Calibrate**, check the calibrant (auto-detected from the filename when possible; supports built-in and custom `.D` or `.cif` files), detector / pixel sizes, wavelength/energy, and starting distance. Valid edits apply when leaving the field or pressing Enter. **Load .poni**, **Enter manually**, and **Save .poni** stay available as footer actions. Processing uses the native Rust/Dioptrin backend.
3. Click **Auto-calibrate** to find rings, identify indices, and refine the full geometry across all visible detector rings in one step (with live progress, cancellation, and wavelength-mismatch diagnostics).
4. For manual picking or fine-tuning, open **Manual** (or press **P** to jump to Manual with picking enabled). The **Ring / Auto / Pick peaks** strip lives in **Manual** alongside peak-search settings, the peak group table, mask overlay controls, and per-parameter fit checkboxes.
5. Open **Validate** to inspect ring overlays, cake, integrated pattern (with a resizable divider between images and pattern), RMS residual, **Fit Rotation 3 (polarization)**, and **Distortion correction…** (see [the user manual's distortion correction guide](../../manual/src/content/docs/guides/distortion-correction.md) for single- and multi-configuration panel distortion workflows). Linked click inspection is shared by Integration and Map. Change **Calibrant** in Validate to inspect a different reference without changing the geometry.
6. Inspect or edit complete geometry through the **pyFAI / Fit2D** view, then save a `.poni` calibration with the footer action.
   every tab. Geometry and fit drafts persist while switching tabs; apply
   geometry edits or refit changed selections before saving.
   Alternatively, use **Load .poni** or **Enter manually** from any tab, without
   picking peaks.
   The geometry in a saved `.poni` file describes the image as shown, after the
   rotate and flip buttons. The file records that view in a
   `# Dioptas image orientation: <view>` comment, next to `# Calibrant:`.
   pyFAI ignores both comments. Loading the file in Dioptas turns the open
   image to the recorded view; files without the comment keep the current view.
   Without rotate or flip buttons, a saved `.poni` works in pyFAI on the raw
   image: Dioptas shows rows bottom-up, and the file records this as pyFAI
   detector orientation 2. Calibrations with plain pixel sizes are saved this
   way when an image is open; without one, the image size is unknown and the
   older uniform-pixel format, which describes the flipped image, is written.
8. Switch to **Mask** for drawing, geometric selections, thresholds, automatic
   masks and mask files; see [Mask parity](../parity/MASK_PARITY.md). Switch to
   **Integration** for image/cake/pattern display, integration options, shared
   masks, backgrounds, corrections, overlays/phases and Qt-style pattern saving;
   see [Integration parity](../parity/INTEGRATION_PARITY.md). Calibration also offers mask load/use,
   image transformations, detector definitions, distortion splines, and custom
   calibrant `.D` files.

The image readout and peak-table positions count rows downward from the top.
The detector picture keeps its existing orientation. Scientific geometry and
stored control points retain the existing Dioptas bottom-left convention; the
UI converts row labels without flipping the data. See
[the calibration comparison](../parity/CALIBRATION_PARITY.md) for coverage and differences.

Display intensity limits, linear/logarithmic scaling, and color maps do not
change scientific arrays. Detector images, masks and cake arrays are transferred at their complete spatial
resolution (no display decimation). Zoom therefore resolves the original
detector pixels; calculations, brush edits and pixel readouts also use original
resolution. Display payloads use float32; scientific arrays retain their source
precision independently of the display buffers.

## Changing detector or image dimensions

Opening an image with different source dimensions first offers **Cancel** or
**Open and reset calibration**. Cancel preserves the current image, geometry,
mask, background, corrections and history. Accepting opens the new image without
calibration while retaining the current workspace and tab. It clears detector geometry,
pixel setup, distortion, picked peaks, masks (including enabled mask plugins),
image background/corrections and the previous integration/cake. Image orientation
returns to its original state. Load a matching `.poni` or check the detector/pixel
sizes and calibrate again. Wavelength/distance start values, integration
preferences, overlays and phases remain available; automatic saving and
Autoprocess turn off.

The small **Reset calibration** icon beside **Load .poni** offers the same reset
while retaining the current image. Use it when changing detectors even if the
new detector has the same dimensions. Ordinary same-size image loads preserve
the current calibration, mask and image processing. Rotation is accounted for
when comparing source dimensions.

Previous/next image and frame navigation use the same compatibility check.
Autoprocess stops with a message on a size change instead of silently applying
the old geometry. When a PONI declares detector dimensions, incompatible image
loads prompt even if no image was previously loaded; loading that PONI onto an
incompatible current image is refused. Legacy/custom PONIs without dimensions
cannot establish the expected image size, so their first image establishes it.
Equal dimensions alone cannot establish that a calibration belongs to a detector.

The native and headless image-change checks cover this workflow. Run
`node scripts/image_change_smoke.mjs` from the repository root for the real-model headless
workflow, or add `--webkit`. It checks confirmation, cancellation/Escape and
focus restoration, reset/reload, ordinary same-size switching and compact layout
at both text sizes. Evidence is written to `artifacts/image-change/`.
