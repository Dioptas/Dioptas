---
title: Projects and configurations
description: Save and reopen your work, recover a session, and work with several detectors side by side.
---

## Projects

A project is one `.dio` file that holds a whole session: the image references, calibration, mask, integration options, background (including whether manual image background subtraction is enabled) and corrections, overlays, phases, a loaded Batch series or map, plus any active EuXFEL run metadata and live ZeroMQ stream preset.

The project controls above **Settings** in the left sidebar provide **Open project**, **Save project** (saves in place once a project has a filename, or prompts for a file the first time), **Save project as** (`⌘ / Ctrl + Shift + S`, pre-filling the current filename and folder), and **New project** (clears the workspace). Once a project has a name, it is shown above the icons, and Dioptas asks for confirmation before replacing unsaved applied work on Open or New Project.

Good to know:

- A project saves the options you have **applied**. A value you are still typing, or a geometry edit that is not applied yet, stays in the session and is not written.
- Projects contain no Undo history.
- A project can hold a calibration without an image. This is useful as a starting point for a new sample on the same setup.
- Dioptas reads current format-2 `.dio` files. Projects from older Qt versions must be opened and re-saved, or exported, with a compatible Qt version. Keep the original file and save under a new name when you move a project to a newer version.

In Mask mode, Ctrl/⌘ + S saves the mask file instead.

## Session recovery

Dioptas keeps an automatic checkpoint of the current session, separate from your project files. It is written when you close the application normally, and every ten minutes while there are changes.

At the next ordinary start, if a checkpoint exists, you are asked to **Restore** it or **Start fresh** (an explicit choice is required; `Escape` does not dismiss the recovery dialog). Restoring also brings back Undo and Redo steps, within a size limit. Starting Dioptas with a file to open skips the question.

The checkpoint never touches your saved `.dio` files. It is a safety net; save a project for anything you want to keep.

## Configurations

A configuration is one detector's complete setup: its image, calibration, mask and processing. With several configurations you can work on several detectors of one experiment in the same session and combine their patterns—or hold multiple calibration exposures of the same detector at different beam-center positions or detector distances for joint [detector distortion correction](/Dioptas/manual/guides/distortion-correction/).

Configurations are switched off by default. Tick **Settings → Configurations → Enable configurations**, or press **Shift + C** in the workspace.

![Integration mode with the configuration toolbar above the workspace.](../../../assets/screenshots/configuration-toolbar.jpg)

*The configuration toolbar above the workspace, here with a single configuration.*

| Control | Purpose |
| --- | --- |
| **Configuration** | Switch between configurations using the color-coded pill buttons (double-click the active button to rename). Automatically switches to a dropdown when more than six configurations exist or window width is narrow |
| **Add**, **Duplicate**, **Rename**, **Remove** | Icon buttons to add a configuration (starts from the current processed image and calibration with default processing settings; projects support up to 64 configurations), duplicate the active configuration (including masks and processing settings), rename it, or remove it (with inline confirmation) |
| **File** ‹ › | Step every configuration to its previous or next file together |
| **Folder** ‹ › | Step every configuration to its previous or next folder together |

The arrows in the Image tab still browse the active detector only.

### Combining detectors

With two or more configurations, the toolbar adds detector combination controls. Combination requires calibrated images and **Correct solid angle** (in **Settings → Integration**).

![Integration mode with two calibrated configurations showing the Group, Factor, Trim, Match now, Auto match, Combine patterns and Combined cake controls.](../../../assets/screenshots/configuration-combination.jpg)

*Two calibrated configurations in the toolbar with **Group**, **Factor**, **Trim**, **Match now**, **Auto match**, **Combine patterns**, **Show detector contributions**, **Save combined pattern** and **Combined cake**.*

| Control | Purpose |
| --- | --- |
| **Group** | Assign each configuration to a combine group (`1` and `2` initially; group `3` appears at 6+ configurations and `4` at 8+) or **Off** to keep it standalone. When mixed groups are used, each configuration button shows a `G1`, `G2` or `Off` badge |
| **Factor** | Multiplicative scale factor applied to the active configuration before combining |
| **Trim** `%` | Trims inner and outer overlap edges (and sparse corner tails) of each detector inside overlapping regions without cutting the outer start or end of the combined pattern (default `5%`, range `0`–`50%`; set `0` to disable) |
| **Match now** and options arrow (`▾`) | Fits detector scale factors once across overlapping radial regions against the chosen **Reference** detector. The options menu selects the algorithm (**Median ratio**, **Integrated area**, **Robust Huber**, or **Weighted LSQ**), chooses the **Reference** detector, and reports the overlap bin count and residual percentage from the last fit |
| **Auto match** | Continuously re-matches detector factors on every reload or live shot (`Off`, `On`, `Waiting`, or an amber `Warning` if the latest fit failed and previous factors remain in use) |
| **Combine patterns** | Merges 1D patterns from the active combine group (`Off`, `On`, or `Waiting` when detectors do not yet have matching shots/runs). While active, **As Overlay** captures the combined pattern—named from exposure metadata (shared EuXFEL run/shot/average, live stream train/sequence ID, or source filenames)—and phase lines automatically extend across the combined range |
| **Show detector contributions** (eye icon) | Overlays each individual detector's scaled contribution on the combined pattern plot |
| **Save combined pattern** (save icon) | Saves the combined 1D pattern to disk |
| **Combined cake** | Merges calibrated 2D cakes from the active combine group into a single cake display |
| **Allow fixed reference** | Appears when a static file configuration shares a group with a live streaming configuration, allowing its current frame to be combined and matched against incoming live shots (relabels to **Fixed reference · On** when active). Changing the file, stream assignment or group resets this choice |

Switching configurations off hides the toolbar and turns combination off, but keeps every configuration and the active selection. Opening a project that uses combination switches them on again.

### How the toolbar arrows find the next file

Files of one experiment usually differ in a number in the filename or in the folder name. The rules are in **Settings → Configurations**.

![Settings, Configurations page with Enable configurations ticked and the file and folder browsing rules.](../../../assets/screenshots/settings-configurations.jpg)

*Browsing rules. Each rule shows the current filename or folder with the number it will change.*

- **Number from right** says which number advances: 1 is the last number in the name, 2 the one before, and 0 lets Dioptas find a matching number automatically.
- **Step size** is how far one click moves.
- **Advance filename with folder** also advances the filename number when moving to the next folder.
- **Use MEC preset** fills in the convention used at the MEC instrument; **Reset browsing** returns to the defaults.

These rules are remembered on your computer.
