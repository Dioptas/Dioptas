---
title: Detector distortion correction
description: Fit, preview, apply and export panel and spatial detector distortion models, including multi-exposure calibration for tiled detectors such as Dectris Eiger.
---

A rigid-plane calibration treats every pixel as lying on a single flat, uniform grid. When a physical detector departs from that ideal grid—because of fiber-optic taper distortion, panel curvature, or slightly misaligned sensor modules—the calibrated rings still show systematic errors even after refining distance, beam center and tilts.

Open **Calibration → Validate → Distortion correction…** to fit a spatial distortion model from your calibration rings, check whether it improves held-out points, apply it to your configurations, and export it as a NeXus `.h5` detector file or `.spline` file.

## When to use distortion correction

Inspect the cake and integrated pattern in **Calibration → Validate** or **Integration → Cake** after a standard calibration:

- **Residual tilts or beam-center errors** produce smooth sine-like oscillations around $360^\circ$ in the cake. Refine the geometry first before fitting distortion.
- **Smooth optical or bow distortion** produces systematic waves across the cake that cannot be removed by refining distance, **PONI 1 / 2**, or **Rotation 1 / 2**.
- **Tiled-panel misalignment** (for example on multi-module pixel detectors) produces **abrupt step discontinuities** in the cake lines across inter-module gaps, which broaden or split peaks in the integrated 1D pattern—especially at high $2\theta$.

## Choosing a distortion model

The **Detector distortion correction** dialog offers four parameterizations under **Distortion model**:

| Model | Geometry modeled | Model controls | Typical detectors | Dialog export |
| --- | --- | --- | --- | --- |
| **Smooth B-spline (.spline)** | Smooth 2D in-plane displacement field $(\delta d_1, \delta d_2)$ | **Control grid** (`4`–`24`), **Smoothness** | Fiber-optic tapers (MAR CCD, Rayonix) or general smooth distortions | **Save .spline** |
| **Radial optical / taper (.spline)** | Low-parameter radial pincushion/barrel distortion plus low-order harmonic terms | **Max radial order** (`Order 3 (cubic)`, `Order 5 (quintic)`, `Order 7`) | CCD or image-plate optical tapers, especially from a single exposure | **Save .spline** |
| **Detector bow Δz (.h5)** | Smooth polynomial out-of-plane curvature $\Delta z(d_1, d_2)$ | **Polynomial degree** (`Degree 2`–`Degree 5`), **Smoothness** | Large flat-panel detectors (PerkinElmer, Varex, Dexela) | **Save .h5** |
| **Per-module rigid offsets (.h5)** | Independent rigid in-plane shifts $(\Delta d_1, \Delta d_2)$, optional in-plane rotation $\Delta\theta_z$, and optional per-module $\Delta z$ | **Module H · px**, **Module W · px**, **Gap H · px**, **Gap W · px**, **Fit in-plane rotation per module**, **Fit out-of-plane Δz per module** | Tiled hybrid-pixel detectors (Dectris Eiger / Eiger2, Pilatus, Jungfrau) | **Save .h5** |

### Why tiled detectors need a per-module model

Tiled detectors such as **Dectris Eiger**, **Eiger2**, **Pilatus**, and **Jungfrau** are built from separate rectangular sensor modules separated by inactive gaps. Each module is internally a rigid silicon or CdTe crystal on a precise pixel grid, whereas the **relative alignment between modules** can vary by fractions of a pixel to a few pixels—including both **in-plane translation** $(\Delta d_1, \Delta d_2)$, a small **in-plane mounting twist** $\Delta\theta_z$, and small **out-of-plane steps** $\Delta z$. Even a $0.2^\circ$ twist on a `1028 px` wide module shifts opposite ends by nearly $\pm 1.8\ \text{px}$ in opposite directions, slanting Bragg segments across that individual panel as well as stepping across the seams.

A smooth `.spline` cannot represent sharp jumps or opposing tilts across module seams without smoothing across adjacent panels or distorting the gaps. **Per-module rigid offsets (.h5)** instead fits one rigid translation $(\Delta d_1, \Delta d_2)$—plus optional **in-plane rotation** $\Delta\theta_z$ and **out-of-plane offset** $\Delta z$—to each module while keeping pixels inside each module on a rigid grid, and exports the resulting 3D pixel-corner map as a NeXus `.h5` detector definition.

## Why multiple beam-center positions matter

Powder Debye–Scherrer rings only measure the **radial** component of pixel displacement perpendicular to the rings, and in a single exposure an out-of-plane panel offset $\Delta z$ shifts a ring radially by

$$\Delta r \approx \Delta z \tan 2\theta,$$

which can trade off against an in-plane radial shift, a module rotation, or the overall sample-to-detector distance.

Recording calibration exposures of the **same detector** (same image dimensions and pixel pitch) at **multiple lateral X/Y stage positions**—moving the direct beam center across different panels—breaks those degeneracies cleanly even at a single sample-to-detector distance:

- Moving the beam center flips and rotates the radial ring direction $\hat{r}$ across each module, constraining both $(\Delta d_1, \Delta d_2)$ and the in-plane rotation $\Delta\theta_z$ along and across the module.
- Seeing a panel from opposite sides of the beam reverses the radial vector while leaving $\Delta z \tan 2\theta$ outward from the beam, separating $\Delta z$ from rigid shifts and from overall distance.
- Including a second detector distance also helps when lateral stage travel is limited.

In Dioptas, you supply those multiple exposures by placing each calibrated image in its own **Configuration** and selecting them together under **Exposures (configurations)**.

## Worked example: Dectris Eiger2 9M (synthetic data)

:::note[Synthetic example data]
The Eiger2 CdTe 9M images in this walkthrough are **simulated synthetic data**, not real experimental measurements. They were generated for a $3262 \times 3108$ pixel ($75\ \mu\text{m}$) **Eiger2 CdTe 9M** detector (`6 × 3` panels of `512 × 1028` pixels with `38 × 12` pixel gaps) using CeO₂ diffraction rings at $\lambda = 0.4133\ \text{\AA}$ ($\approx 30\ \text{keV}$) at a fixed `180 mm` distance, Poisson shot noise, Gaussian readout noise, and deliberately pronounced artificial per-panel misalignments (shifts up to $\pm 2.6\ \text{px}$, in-plane rotations from $\pm 0.17^\circ$ to $\pm 0.25^\circ$, and out-of-plane steps $\Delta z$ of $\pm 0.15$ to $\pm 0.30\ \text{mm}$) so that both the seam jumps and the intra-panel cake slant are clearly visible. Real factory-aligned Dectris detectors typically show much smaller residual offsets.
:::

### 1. Enable Configurations and calibrate each shifted exposure

1. Enable multi-configuration mode by ticking **Settings → Configurations → Enable configurations** (or pressing **Shift + C**).
2. In **Calibration → Calibrate**, click **Open image** and load the centered calibrant exposure at **Distance · mm** = `180`. Dioptas automatically detects and masks the inter-module gaps on load.
3. Verify **Detector** (`Eiger2 CdTe 9M`, $75\ \mu\text{m}$ pixels), **Calibrant** (`CeO2`), **Wavelength · Å** (`0.4133`), **Polarization** (`0.95`), and **Distance · mm** (`180`), then click **Auto-calibrate**. Use **Rename** in the configuration toolbar to label it `Center`.
4. Click **Add** in the configuration toolbar to create a second configuration (inheriting the same `180 mm` detector distance and wavelength settings), switch back to **Calibrate**, open the exposure where the beam center was translated to the top-left panel region, click **Auto-calibrate**, and rename it `Top-left`.
5. Repeat with **Add** for the `Bottom-right` and `Top-right` beam-center positions—all recorded at the **same `180 mm` sample-to-detector distance**—so rings cross every module from distinct directions:

| **Center** (`180 mm` · PONI 1 $\approx 122\ \text{mm}$, PONI 2 $\approx 116\ \text{mm}$) | **Top-left** (`180 mm` · PONI 1 $\approx 160\ \text{mm}$, PONI 2 $\approx 78\ \text{mm}$) |
| --- | --- |
| ![Synthetic Eiger2 CdTe 9M CeO2 exposure with centered direct beam at 180 mm.](../../../assets/screenshots/distortion-eiger9m-beam-center.jpg) | ![Synthetic Eiger2 CdTe 9M CeO2 exposure with top-left beam center at 180 mm.](../../../assets/screenshots/distortion-eiger9m-beam-top-left.jpg) |
| **Bottom-right** (`180 mm` · PONI 1 $\approx 84\ \text{mm}$, PONI 2 $\approx 154\ \text{mm}$) | **Top-right** (`180 mm` · PONI 1 $\approx 156\ \text{mm}$, PONI 2 $\approx 152\ \text{mm}$) |
| ![Synthetic Eiger2 CdTe 9M CeO2 exposure with bottom-right beam center at 180 mm.](../../../assets/screenshots/distortion-eiger9m-beam-bottom-right.jpg) | ![Synthetic Eiger2 CdTe 9M CeO2 exposure with top-right beam center at 180 mm.](../../../assets/screenshots/distortion-eiger9m-beam-top-right.jpg) |

*The four synthetic Eiger2 CdTe 9M CeO₂ calibration exposures recorded at a fixed `180 mm` distance while translating the detector laterally to place the direct beam in four different positions (`Center`, `Top-left`, `Bottom-right`, and `Top-right`).*

![Calibration Validate tab with the Center synthetic Eiger2 CdTe 9M CeO2 exposure active in the four-configuration toolbar.](../../../assets/screenshots/distortion-eiger9m-configs.jpg)

*The **Validate** tab after auto-calibrating four shifted beam-center exposures (`Center`, `Top-left`, `Bottom-right`, `Top-right`, all at `180 mm`) of the synthetic misaligned Eiger2 CdTe 9M detector. Before distortion correction, the `Center` fit has an RMS deviation of `0.03643°` across `1949` points and `32` rings.*

### 2. Inspect the uncorrected cake and 1D pattern

Switch to **Integration**, click **Cake**, and zoom horizontally onto the high-angle region (`17.0°`–`23.6°` $2\theta$) using **X-range zoom** on the cake and pattern:

![Uncorrected Integration Cake and 1D pattern on the synthetic Eiger2 CdTe 9M Center exposure.](../../../assets/screenshots/distortion-eiger9m-before-cake.jpg)

*Before distortion correction (synthetic `Center` CeO₂ data, `17.0°`–`23.6°` $2\theta$): the vertical Bragg lines in the cake both step across module gaps and slant noticeably across individual rotated panels, broadening and splitting the 1D diffraction peaks (for example to roughly `505` a.u. at `19.16°`).*

### 3. Configure and estimate the per-module distortion

Return to **Calibration → Validate** and click **Distortion correction…**:

1. Under **Exposures (configurations)**, tick all eligible configurations you want to fit together (`Center`, `Top-left`, `Bottom-right`, and `Top-right`). Only calibrated configurations with matching image dimensions and pixel pitch can be combined.
2. Under **Distortion model**, select **Per-module rigid offsets (.h5)**.
3. Check the module and gap dimensions (**Module H · px**, **Module W · px**, **Gap H · px**, **Gap W · px**). Dioptas fills in built-in presets for common detector families and also provides **Auto-detect modules from image** to read the layout directly from the sentinel gap bands in the open image:

| Detector family | Module H × W (px) | Gap H × W (px) |
| --- | --- | --- |
| **Eiger2** | `512 × 1028` | `38 × 12` |
| **Eiger** | `514 × 1030` | `37 × 10` |
| **Pilatus** | `195 × 487` | `17 × 7` |
| **Jungfrau** | `512 × 1024` | `36 × 8` |

4. Tick **Fit in-plane rotation per module** so each module can refine its own in-plane rotation angle alongside its $(\Delta d_1, \Delta d_2)$ shift. (This works best with 2+ shifted beam centers or well-covered rings across the width of each module.)
5. Tick **Fit out-of-plane Δz per module** when fitting 2+ beam centers or distances so each panel can also refine its $\Delta z$ offset along the beam direction. (For a single exposure, leave **Fit out-of-plane Δz per module** unchecked to avoid distance–$\Delta z$ degeneracy.)
6. Leave **Re-picking passes** at `3` (or increase up to `6` if initial panel shifts or corner rotations are large enough that outer rings need several re-extraction passes to pull onto the corrected positions).
7. Click **Estimate distortion**.

![Detector distortion correction dialog after multi-configuration per-module estimation with rotation on synthetic Eiger2 9M data.](../../../assets/screenshots/distortion-eiger9m-dialog.jpg)

*Multi-configuration **Per-module rigid offsets (.h5)** fit across the four shifted synthetic Eiger2 CdTe 9M exposures. The displacement quiver map shows the rotational twist across each panel (`Max |δ|: 8.05 px`), **Statistically significant (CV)** confirms the fit generalizes out-of-sample across `8918` control points and `3` passes, **RMS (px)** drops from `3.652 → 0.264` (**CV RMS (px)** `0.265`), and **RMS (2θ)** drops from `0.0622° → 0.0046°`, with each exposure's effective PONI distance converging cleanly to `180.00`–`180.08 mm`.*

### 4. Apply and verify the corrected cake and pattern

Click **Apply to 4 configs** (or **Apply to configuration** for a single exposure) to attach the fitted 3D pixel-corner detector map and refined per-exposure PONI distances (`Center` `180.02 mm`, `Top-left` `180.08 mm`, `Bottom-right` `180.00 mm`, `Top-right` `180.01 mm`) to each selected configuration, then close the dialog.

Returning to **Integration → Cake** over the same `17.0°`–`23.6°` range shows the result immediately:

![Corrected Integration Cake and 1D pattern after applying per-module translation, rotation, and Δz distortion to the synthetic Eiger2 9M data.](../../../assets/screenshots/distortion-eiger9m-after-cake.jpg)

*After applying the **Per-module rigid offsets (.h5)** correction to the same synthetic `Center` CeO₂ data (`17.0°`–`23.6°` $2\theta$): the Bragg lines run straight, untwisted, and vertical across every module gap, and the split peaks collapse into sharp, symmetric 1D reflections reaching around `1225` a.u. at `19.16°`.*

## Saving and reusing a detector distortion model

Once you are satisfied with the preview or applied correction:

- **Export for reuse**: Click **Save .spline** for **Smooth B-spline (.spline)** and **Radial optical / taper (.spline)** (choosing an `.h5` filename writes a NeXus `.h5` detector instead), or **Save .h5** for **Detector bow Δz (.h5)** and **Per-module rigid offsets (.h5)**, which include 3D pixel coordinates and therefore export only to NeXus `.h5`.
- **Load in future experiments**: In **Calibration → Calibrate**, expand **Detector & distortion files** and click **Detector file** to load your saved `.h5` or `.nxs` file (or **Distortion spline** for a `.spline` file) before calibrating your sample distance and beam center for a new beamline setup.
- **Saving `.poni` files and `.dio` projects**: Saving a `.poni` file via **Save .poni** writes a companion `.nxs` (detector) or `.spline` (distortion) asset alongside the `.poni` when needed; keep companion files together with the `.poni`. Saving a `.dio` project embeds the full detector model and distortion state directly inside the project file.
- **Undoing or clearing**: Applying a distortion field is recorded in each configuration's Undo/Redo history. To remove an active distortion and revert to the uniform detector grid, click **Clear active distortion** in the dialog (or **×** on the distortion banner at the top of the Calibration task panel).

## Tips and troubleshooting

- **Image size and pixel pitch must match**: Multi-configuration distortion fitting checks image dimensions for checkbox eligibility in the dialog and verifies matching pixel sizes during estimation (all selected exposures must come from the same physical detector).
- **Single-exposure limits**: With only one exposure, leave **Fit out-of-plane Δz per module** unchecked, and note that modules with very few or no detected ring points are regularized toward zero offset so they do not drift.
- **Not significant (CV)**: If the dialog reports **Not significant (CV)** and **CV RMS (px)** does not improve substantially over **RMS (px)** before correction, the detector already matches its nominal geometry within noise, or the chosen model has more parameters than the visible ring points can constrain.
- **Custom or unexpected module gaps**: If **Auto-detect modules from image** cannot find regular gap bands (for example, if gaps were filled with `0` before export or masked manually), enter **Module H · px**, **Module W · px**, **Gap H · px**, and **Gap W · px** directly from the detector specification.
