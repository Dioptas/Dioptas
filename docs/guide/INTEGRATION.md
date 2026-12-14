# Integration workflow

> Moved from the former desktop README (now `DEVELOPMENT.md`). Source paths and commands are relative to the repository root.

New sessions estimate the number of radial bins from the detector image dimensions
and beam center. To use a fixed count, turn off **Settings → Integration →
Automatic radial binning** and enter the desired number of bins. Saved projects
retain their binning choice.

New sessions trim contiguous leading and trailing exact-zero bins from 1D
integrated patterns by default, including combined-detector patterns and their
exports. **Settings → Integration → Trim leading and trailing zeros** can retain
the full radial grid; saved project choices are honored. Radial coordinates,
counting errors and azimuthal std are sliced together. Internal zeros, negative
intensities and entirely zero patterns are retained. Cakes and the shared stored
Batch/Map grids keep their full binning.

At wider widths Integration follows Qt's pane arrangement: a full-height image/cake
on the left, with tabbed controls above the integrated pattern on the right.
Below 1160 px of workspace width, the controls span above both plots. A docked
Batch then shares the left plot area with Image through an Image/Batch switch;
wider windows retain the image and Batch stack. Switching or resizing keeps
renderers mounted and preserves plot zoom. Drag either divider to resize the
panes; Image/Cake switches the detector display and preserves its independent
intensity controls.

The task tabs also follow Qt's responsive grouping, based on the task panel's own
width: one group below 900 px, primary file/processing controls on the left and
Overlay/Phase on the right at 900–1400 px, and separate Overlay and Phase columns
above 1400 px. Larger text increases these thresholds proportionally. This keeps
image or pattern browsing available beside phase pressure/temperature controls.
Selections are independent across groups; switching a primary tab, resizing or
collapsing retains the selected references and pending field drafts.

The Phase table wraps full phase names and labels P/P₀ and T units in its column
headers. The normal Phase layout retains Qt's left action rail and right-side
compact P/T step fields and apply-to-all. Step fields are 64 px wide and use
the table field height, as does the selected-phase reference chooser. Save/Load
List are compact document-arrow icon buttons beside the step controls. The left
action rail contains phase loading, database, edit and row deletion, then Clear All
between separators and phase up/down arrows at the bottom. Clear All uses the
Overlay list-clear icon and asks for confirmation with Cancel focused. Phase moves
retain the selected phase by identity and participate in Undo/Redo; projects, phase
lists, plot references and newly opened figure exports follow the resulting order.
Below 600 px of phase-panel width, only the step controls move above the table;
the action rail stays on the left. New phases use Qt's generated color
sequence (starting with muted orange, green and teal), and swatches are centered
vertically with each row. Stored or manually selected colors are preserved.
Narrow phase tables show references for the selected phase below the table,
while wider tables retain a reference selector in each row. The native phase
commands and numeric editing behavior are unchanged. `npm run test:integration-responsive`
checks these layouts, real phase edits and Batch switching in headless Chromium
and WebKit.

The save icon at the far left of the lower
image toolbar saves the current Image/Cake view as PNG, scientific image/cake data
as TIFF, or cake data as TXT/CSV through the native file dialog. PNG preserves the
current view and colour settings and omits ROI/inspection markers, matching Qt's
2048-pixel export width. The Image, Pattern, Background, Corrections, Overlay and Phase groups connect to the existing local models. Native file
choosers cover pattern/background/phase files and output/input folders. See
[Integration parity and limitations](../parity/INTEGRATION_PARITY.md) for the implemented
controls, scientific qualifications, tests and shared contracts.

Dragging the pattern background range coalesces pointer movement and current-pattern
refits to at most 30 updates per second. The final release position is retained.
The loaded map stays pending until its separate update is requested or Map is opened.

Overlay uses the same 64 px, table-height fields for Scale and Offset steps,
with padding around their borders. Below 600 px of Overlay-panel width, controls
wrap above the table and Waterfall uses a stacked-trace icon. Its 64 px manual
spacing field sits between Waterfall and Auto, without a text label in the
compact layout. Before actions would wrap, the spacing field hides to preserve
one row. If two rows become necessary, the complete waterfall/background group
moves together and the spacing field returns when it fits. The toolbar reserves
both rows above the table, keeping every control visible and clickable. Separators
distinguish steps, waterfall controls and the background action. Overlay and the pattern
toolbar share the same background icon, showing a diffraction peak above a red
baseline. Auto estimates 10% of each pattern's mean finite intensity above its
minimum, applies the absolute overlay scale, then averages equally across
nonflat patterns and rounds up to a 1/2/5 step. This replaces the previous largest
peak-to-peak range estimate, reducing the influence of narrow high peaks. Existing
offsets are ignored; empty/flat data retain the default fallback. The same Auto
estimate is used when creating Batch waterfall overlays. Headless Integration
responsive checks cover both layouts and text
sizes, actual scale/offset edits, and horizontal overflow in Chromium and WebKit. `node scripts/overlay_responsive_sweep.mjs` additionally sweeps 76 splitter widths per
text size and browser, checking spacing visibility, row transitions, overflow and
actual pointer hit targets above the table.

## Live detector streams

Enable **Show live stream control** in Settings, then open **Stream…** in
Integration → Image. Choose a Karabo Bridge or Metro endpoint and press
**Connect**. On a new connection, leave the dialog open while the first
images arrive. Check the suggested sources and pixel dimensions, then press
**Use sources**. Only assigned configurations switch to Live. Select
**Keep current image** for any other configuration. If you close the dialog
early, **Choose sources** resumes setup while the receiver keeps buffering.
**Cancel connection** stops discovery. A source must have a buffered image
before Dioptas can check its dimensions. If a camera has already dropped out of
the buffer, wait for the next shot or increase the buffer size.

A selected camera
stays selected across missing frames. **Waiting for source** means the last
displayed image may be older than the current buffer position.

The ring buffer keeps the train IDs reported by each detector. Browsing and
live polling prefer an exact match. For a source or Metro view whose name
contains “Varex” (case insensitive), Dioptas also accepts the nearest available
ID within two trains in either direction. For
example, a reference at 100 can match Varex 98 through 102. For a combined
pattern, cake or automatic factor match, all non-Varex IDs must agree and the
largest and smallest IDs in the group must differ by at most two. Separate
messages without IDs cannot be synchronized. A deliberately unassigned
configuration can still provide a static reference.

Check the configuration source mapping for the detector IDs and relative
arrival times. The time difference in milliseconds measures receipt at
Dioptas relative to the selected buffer train. Network latency contributes
to this difference. The displayed train ID and file information retain each
camera's reported ID. If closely spaced events make the offset ambiguous,
check the IDs before interpreting a combined pattern.

### Combining and matching

**Combine patterns** displays the merged curve. Use the arrow beside
**Match now** to choose a method and reference detector. **Match now**
updates the scale factors once. **Auto match** repeats the calculation as
new data arrive. You can inspect the individual scaled curves before
enabling **Combine patterns**. The orange **On** indicator marks enabled
controls. Amber **Waiting** means the setting is enabled but unavailable
for the current detector or shot. **Warning** means Auto match failed and
the previous scale factors remain in use.

You can combine two saved runs while the receiver buffers incoming shots.
Check that you have selected the intended run and frame for each detector.
If one mapped detector shows a run and the other shows Live, switch both to
Runs or both to Live before combining or matching.

To work with a file alongside a live detector, leave the file configuration
unassigned in **Stream…**. Its Image panel shows which detector is streaming
in the background. Set **Group** to **Off** to keep it standalone. If both
configurations share a group, Dioptas suspends combination and matching until
you choose **Allow fixed reference**. This lets each new live shot use the
same file frame. Check the file and scale factors first, since enabled controls
resume immediately. Changing the file, stream assignment or group clears this
choice. A project does not store this permission.

### Reopening a project

Saving a `.dio` while connected or browsing buffered shots stores the
displayed images, combination and matching settings, and a stream preset.
The preset includes endpoints, protocol, socket type, subscription topic,
pulse reduction, buffer limits, detector assignments and linked playback.
Live darks and buffered shots stay in the current session.

Opening the project restores the images offline. In **Integration → Image**,
review the endpoint under **Saved stream**. Choose **Reconnect** to follow
new shots or **Buffer only** to keep viewing your images while shots arrive.
With **Buffer only**, choose **Live** for each detector when ready. Both
options check the saved source names and calibration dimensions. If a
detector was renamed or is unavailable, click **Choose sources** to remap
it while the receiver continues buffering. Opening the picker leaves the
saved assignments intact until you confirm a replacement. Changing pulse
reduction clears incompatible frames and live darks while preserving paused
and background playback.

**Stream…** shows the saved assignments and connection settings. Changing
the settings starts source selection again on connection. **Remove preset**
excludes the connection settings from the next save. A live image path can
still include an endpoint and train ID. Recent endpoints are stored locally
in the browser.

### Live darks

Capture a dark with the beam blocked. Dioptas uses up to 50 matching frames
ending at the current buffer position, ignoring other cameras and mismatched
shapes. It averages finite values per pixel. In Sum mode it first divides
each frame by its pulse count, then scales the dark to the incoming pulse
count during subtraction. A nearby Varex match does not duplicate a sample
in the dark. Live darks apply only to compatible live images.

## EuXFEL caching and web previews

The worker checks the personal disk cache before the shared proposal cache
for eligible data, including shot frames, metadata, darks and averages. When
available, the automatic shared location is `usr/Shared/dioptas-cache` under
the proposal. **Clear** releases personal worker cache entries. Other team
members' shared data remains available and can supply the next request.
Set `DIOPTAS_EUXFEL_SHARED_CACHE=0` before starting the worker to disable
automatic shared caching.

On slower connections the zoom badge shows **Preview** while the browser
displays a 2×2 block-mean image. Wait for the badge to return to the zoom
percentage before inspecting fine detail. A failed navigation leaves the
current image's refinement running.

The native `integration_diagnostics` reply includes
`integrationDiagnostics.retainedArrayBytes`. The detector and raster counts
deduplicate shared arrays across configurations and cached frames. The plan
count covers exposed masks, normalization arrays and lookup tables. These
figures exclude private Dioptrin allocations, GPU storage and history.
The live buffer has its own memory counter.

## EuXFEL runs and live shots

With a stream connected, **Runs** and **Pause** leave the receiver running.
You can inspect a saved run or a frozen live frame while new shots enter the
buffer. The number beside **Live** counts newer buffered frames for the
selected detector. **Live** shows the newest available frame immediately,
even if it arrived several seconds ago. Until the first shot arrives, the
saved image stays visible. Choose **Cancel** to keep viewing the run.
In Runs, compare **Saved train** with **Latest train** to see which exposure
is displayed and which arrived most recently.
Each configuration can stay on a saved run while another follows live shots.

Mapped live detectors start with **Link detector playback** enabled. **Pause**
freezes them together. The arrows step through complete shots and pause playback.
Switching detectors keeps the same shot. **Play** returns to the newest matched
shot and follows incoming shots. **Latest** also resumes a connected stream.
A Varex train ID can differ by up to two from its companion. Each detector
shows its own train ID and the time since Dioptas received the image.

If a detector is late, the last matched shot stays visible while Dioptas waits.
Use the chain icon beside Play or Pause to browse each detector independently,
including unmatched frames. Linking again while paused aligns the other live
detectors to the selected shot. A saved run stays visible until you choose Live.

**Runs** reopens the configuration's remembered run and frame, or opens the
browser if there is no remembered run. Run and live dark subtraction have
separate settings. Live settings show the endpoints and buffer usage.

For Varex, Live requests the dark from the selected run in that configuration.
On a first connection without a proposal, **Dark off** means the live image
has no dark correction. Press **Dark** to open the buffer capture controls,
or open a run in **Runs** to enable **Use rXXXX dark** and **Use latest run**.
If a run dark fails to load, hover over the warning for details and use **Retry**
when ready. Playback remains available. Check the displayed
run number before interpreting the corrected data. Switching to another run
leaves an explicitly disabled dark off and preserves a captured buffer dark.

**Capture from buffer** averages the displayed exposure and earlier buffered
frames from the same detector, then enables that correction for Live. Use this
only with beam-off frames. Capturing a diffraction shot subtracts its signal
from subsequent images. The Image panel's **Capture dark** uses up to ten
frames. The EuXFEL bar uses the remembered frame count or five by default.

Retention depends on the frame and memory limits. If the displayed exposure
falls outside the buffer, the image stays on screen but cannot be revisited
after leaving it. **Stop** ends reception and keeps the buffer. **Clear**
discards buffered frames while keeping the displayed train ID and receipt age.
Dioptas cannot recover shots missed while offline.
