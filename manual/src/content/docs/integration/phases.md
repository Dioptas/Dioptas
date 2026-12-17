---
title: Phases
description: Show the expected reflections of known materials and move them with pressure and temperature.
---

A phase is a reference material whose reflection positions are drawn as vertical lines on the pattern. With an equation of state, the lines move as you change pressure and temperature, which is how pressure is read from a marker material.

![Integration mode, Phase tab with gold and platinum loaded; orange and green reflection lines over the CeO2 pattern.](../../../assets/screenshots/integration-phases.jpg)

*Gold and platinum references loaded over the CeO₂ example. They are shown to illustrate the controls and are not phases of this sample, which is why their lines do not coincide with the peaks.*

## Adding phases

The icons at the left of the tab are, from the top:

| Icon | Purpose |
| --- | --- |
| Folder | **Add phase…** from a JCPDS, CIF or EOSMAT file |
| Database | **Browse EoS Material Database**, the built-in catalog of equations of state: search by material, formula, alias or author, filter individual EoS records, load a phase or export records |
| Pencil | Edit the selected phase in the **Phase Editor**: edit unit-cell parameters, equation of state and thermal models, reflections, add/duplicate/delete EoS records, set the default record, create an independent editable copy, and save `.eosmat` files |
| Trash | Remove the selected phase |
| Clear | Remove all phases, after confirmation |
| Arrows | Move the selected phase up or down |

## The table

| Column | Purpose |
| --- | --- |
| Checkbox | Show or hide the phase's lines |
| Color | Color of the lines and of the name in the legend |
| Name | Name from the phase file |
| **P (GPa)** / **P₀ (GPa)** | Pressure applied to this phase (relabels to **P₀ (GPa)** when **DAC thermal pressure** is enabled in Settings) |
| **T (K)** | Temperature applied to this phase |

Change pressure or temperature by typing, or with the arrows in the field. **P step** and **T step** at the right set the size of one arrow step. With **Apply to all** (shortened to **All** in compact layouts) ticked, a change is applied to every phase at once, which is what you want when all materials are at the same conditions. Untick it to set phases individually.

For a phase with several published references, the **Reference** selector chooses which one is used.

## Reading pressure

1. Load the phase of your pressure marker.
2. Zoom into a few of its reflections in the pattern.
3. Step the pressure until the lines sit on the measured peaks. Use a smaller **P step** for the last adjustment.

For heated samples set the temperature first. How thermal pressure is treated for diamond-anvil-cell work is a project-wide choice in [Settings → Phase](/Dioptas/manual/reference/settings/#phase).

## Lines on the image and elsewhere

**Phases** below the detector image draws the same reflections as rings on the image, or as lines on the cake. The **|** button at the right edge of the pattern hides or shows the lines in the pattern. When **Combine patterns** is active across multiple configurations, phase lines are automatically calculated and extended to cover the full combined pattern range. Phases are also shown in the Batch view and in Map mode's pattern.

## Phase lists

**Save List** and **Load List**, the two document icons at the right, store and restore file-backed phases with their conditions. **Save List** is disabled when any loaded phase is unsaved or comes only from the built-in EoS database without an external file—use **Save project** to preserve all phases regardless of source. Phases are saved with the project as well.
