import {
  checkCakeProfileInteraction,
  checkCakeProfileWidthResize,
} from "./cake_profile_interaction.mjs";
import assert from "node:assert/strict";
import { mkdtemp, rm, mkdir, writeFile, readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { chromium, webkit } from "playwright";
import { expect } from "playwright/test";
import { withWebkit } from "./ui_browsers.mjs";
import { nativeClient, root } from "./native_backend_client.mjs";
import { runExample } from "./test_fixtures.mjs";
import { selectIntegrationDisplay } from "./integration_display.mjs";
import { setInterfaceTextSize } from "./plot_navigation.mjs";
const temporary = await mkdtemp(
  path.join(tmpdir(), "dioptas-detector-source-"),
);
const source = path.join(temporary, "sources.h5"),
  artifacts = path.join(root, "artifacts/detector-window");
runExample("hdf5_source_fixture", source);
// A disabled, loaded flat field is still a valid Qt correction preview.
const flat = path.join(temporary, "flat.npy");
let header = "{'descr': '<f8', 'fortran_order': False, 'shape': (24, 32), }";
while ((10 + header.length + 1) % 64) header += " ";
header += "\n";
const flatBytes = Buffer.alloc(10 + header.length + 768 * 8);
flatBytes.set(Buffer.from([147, 78, 85, 77, 80, 89, 1, 0]));
flatBytes.writeUInt16LE(header.length, 8);
flatBytes.write(header, 10);
for (let i = 0; i < 768; i++)
  flatBytes.writeDoubleLE(2 + i / 768, 10 + header.length + i * 8);
await writeFile(flat, flatBytes);
const results = [];
try {
  for (const [name, type] of [["chromium", chromium], ...withWebkit(webkit)]) {
    const native = nativeClient();
    let browser;
    try {
      assert.equal((await native.invoke("__host__")).runtime, "rust");
      await native.invoke("open_image", {
        path: source,
        dataset: "/a",
        frame: 3,
      });
      await native.invoke("manual_geometry", {
        convention: "pyfai",
        values: {
          dist: 150,
          poni1: 1.2,
          poni2: 1.6,
          rot1: 0,
          rot2: 0,
          rot3: 0,
          wavelength: 0.4,
          pixel1: 100,
          pixel2: 100,
          polarization_factor: 0.99,
        },
      });
      await native.invoke("integration_settings", {
        bins: 24,
        cake_bins: 12,
        trim_zeros: false,
      });
      assert.equal(
        (await native.invoke("integration_flat_field", { path: flat })).ok,
        true,
      );
      assert.equal(
        (await native.invoke("integration_flat_field", { enabled: false })).ok,
        true,
      );
      browser = await type.launch({ headless: true });
      const context = await browser.newContext({
          viewport: { width: 1000, height: 668 },
        }),
        errors = [];
      context.on("page", (p) =>
        p.on("pageerror", (e) => {
          errors.push(e.message);
          console.error(`${name}: ${e.message}`);
        }),
      );
      let previewRequests = 0;
      let profileRequests = 0;
      let savedProfiles = 0;
      let inFlight = 0;
      let lastActivity = performance.now();
      await context.exposeBinding("__nativeInvoke", async (_, a, p = {}) => {
        const tracked = !["progress", "pixel"].includes(a);
        if (tracked) {
          inFlight++;
          lastActivity = performance.now();
        }
        try {
          if (a === "integration_correction_preview") previewRequests++;
          if (a === "cake_profile") profileRequests++;
          if (a === "save_cake_profile")
            p = { ...p, path: path.join(temporary, `${name}-profile.xy`) };
          const result = await native.invoke(a, p);
          if (a === "save_cake_profile") savedProfiles++;
          return native.browserResult(result);
        } finally {
          if (tracked) {
            inFlight--;
            lastActivity = performance.now();
          }
        }
      });
      await context.addInitScript(() => {
        window.pywebview = {
          api: { invoke: (a, p) => window.__nativeInvoke(a, p) },
        };
      });
      const page = await context.newPage();
      page.setDefaultTimeout(20000);
      await page.goto(pathToFileURL(path.join(root, "dist/index.html")).href);
      const ready = async () => {
        // Wait for a continuous quiet period so effect- or timer-scheduled
        // follow-up commands (such as 25 ms correction-preview polls) settle.
        await expect
          .poll(
            async () =>
              (await page.locator(".spin").count()) === 0 &&
              inFlight === 0 &&
              performance.now() - lastActivity >= 90,
            { timeout: 20000, intervals: [25, 50] },
          )
          .toBe(true);
        await page.evaluate(
          () =>
            new Promise((resolve) =>
              requestAnimationFrame(() => requestAnimationFrame(resolve)),
            ),
        );
      };
      await page
        .getByRole("button", { name: "Integration", exact: true })
        .click();
      await ready();
      await page.getByRole("tab", { name: "Image", exact: true }).click();
      await selectIntegrationDisplay(page, "image");
      const popup = page.waitForEvent("popup");
      await page
        .getByRole("button", { name: "Undock detector image", exact: true })
        .click();
      let child = await popup;
      await child.getByTestId("detector-canvas").waitFor();
      const checkShape = async (w, h) =>
        child.waitForFunction(
          ([w, h]) => {
            const d = document.querySelector(
              '[data-testid="detector-canvas"]',
            )?.dataset;
            return d?.fullWidth === String(w) && d?.fullHeight === String(h);
          },
          [w, h],
        );
      await checkShape(32, 24);
      await page.getByLabel("Image source", { exact: true }).selectOption("/b");
      await ready();
      assert.equal(
        (await native.invoke("state")).state.selectedImageSource,
        "/b",
      );
      assert.equal((await native.invoke("state")).state.integration.frame, 2);
      // Source metadata and pixels are published together (B clamps A's frame 3 to B2).
      await child.getByTestId("detector-canvas").hover();
      await expect(
        child
          .getByTestId("detector-readout")
          .locator('[data-field="I"] .plot-coordinate-value'),
      ).toHaveText("31");
      const science = async () => {
        const reply = await native.invoke("state");
        return {
          state: reply.state,
          pattern: reply.pattern,
          image: reply.image.bufferId,
          rawImage: reply.rawImage.bufferId,
          mask: reply.mask.bufferId,
        };
      };
      // Joint regression with the already consolidated Q axis and profile view.
      await page
        .getByRole("button", { name: "Pattern unit Q", exact: true })
        .click();
      await ready();
      await child.mouse.click(400, 300);
      await ready();
      assert.equal(
        await child
          .getByRole("button", { name: "Azimuthal profile", exact: true })
          .count(),
        0,
      );
      await child.getByRole("button", { name: "Cake", exact: true }).click();
      await ready();
      await child
        .getByRole("button", { name: "Azimuthal profile", exact: true })
        .click();
      await ready();
      let profile = child.getByRole("region", {
        name: "Azimuthal profile",
        exact: true,
      });
      await profile
        .getByTestId("cake-profile-canvas")
        .waitFor()
        .catch(async (error) => {
          await mkdir(artifacts, { recursive: true });
          await child.screenshot({
            path: path.join(artifacts, `${name}-profile-open-failure.png`),
          });
          console.error(
            await child
              .locator("textarea")
              .first()
              .inputValue()
              .catch(() => error.message),
          );
          throw error;
        });
      await child.getByRole("button", { name: "Image", exact: true }).click();
      await profile.waitFor({ state: "hidden" });
      await child
        .getByRole("button", { name: "Azimuthal profile", exact: true })
        .waitFor({ state: "detached" });
      await ready();
      const hiddenProfileReads = profileRequests;
      await child.getByTestId("detector-canvas").click();
      await ready();
      assert.equal(profileRequests, hiddenProfileReads);
      await child.getByRole("button", { name: "Cake", exact: true }).click();
      await ready();
      await profile.getByTestId("cake-profile-canvas").waitFor();
      assert.equal((await native.invoke("state")).state.unit, "q_A^-1");
      const savesBefore = savedProfiles;
      await profile
        .getByRole("button", { name: "Save azimuthal profile", exact: true })
        .click();
      await ready();
      // The save shows no spinner; read the file only after its command returned.
      for (
        const deadline = Date.now() + 10_000;
        savedProfiles === savesBefore && Date.now() < deadline;
      )
        await page.waitForTimeout(50);
      assert.ok(savedProfiles > savesBefore, "The profile save completed");
      assert.match(
        await readFile(path.join(temporary, `${name}-profile.xy`), "utf8"),
        /[0-9]/,
      );
      const sourceScience = await science();
      const checkProfileAlignment = async () => {
        const read = async (node) =>
          node.evaluate((el) => {
            const r = el.getBoundingClientRect(),
              d = el.dataset;
            return {
              x: r.x,
              right: r.right,
              top: r.y + +d.plotTop,
              bottom: r.y + +d.plotTop + +d.plotHeight,
              min: +d.viewYMin,
              max: +d.viewYMax,
            };
          });
        const p = await read(profile.getByTestId("cake-profile-canvas")),
          c = await read(child.getByTestId("cake-canvas"));
        assert.ok(
          p.right <= c.x + 1 &&
            Math.abs(p.top - c.top) < 1.1 &&
            Math.abs(p.bottom - c.bottom) < 1.1,
          JSON.stringify({ p, c }),
        );
        assert.equal(p.min, c.min);
        assert.equal(p.max, c.max);
      };
      await checkProfileAlignment();
      await checkCakeProfileWidthResize(
        child,
        profile.getByTestId("cake-profile-canvas"),
        child.getByTestId("cake-canvas"),
        ready,
      );
      const bandToggle = profile.getByRole("button", {
        name: "Show profile bin width",
        exact: true,
      });
      const selectedBand = await child
        .getByTestId("cake-canvas")
        .getAttribute("data-profile-window");
      assert.ok(selectedBand, "Detached cake shows its native profile window");
      const readsBeforeBandToggle = profileRequests;
      await bandToggle.click();
      await ready();
      assert.equal(
        await child
          .getByTestId("cake-canvas")
          .getAttribute("data-profile-window"),
        null,
      );
      await bandToggle.click();
      await ready();
      assert.equal(
        await child
          .getByTestId("cake-canvas")
          .getAttribute("data-profile-window"),
        selectedBand,
      );
      assert.equal(
        profileRequests,
        readsBeforeBandToggle,
        "The detached toggle is display-only",
      );
      await checkCakeProfileInteraction(
        child,
        profile.getByTestId("cake-profile-canvas"),
        child.getByTestId("cake-canvas"),
        ready,
      );
      await profile.getByTestId("cake-profile-canvas").press("+");
      await ready();
      await checkProfileAlignment();
      await child.getByTestId("cake-canvas").press("+");
      await ready();
      await checkProfileAlignment();
      await profile.getByTestId("cake-profile-canvas").press("f");
      await ready();
      await checkProfileAlignment();
      await child.screenshot({
        path: path.join(artifacts, `${name}-shared-profile.png`),
      });
      const sourceMaximum = await child
        .getByTestId("cake-canvas")
        .getAttribute("data-intensity-max");
      await page.getByRole("tab", { name: "Corrections", exact: true }).click();
      await page
        .getByRole("navigation", { name: "Correction type" })
        .getByRole("button", { name: "Flat field", exact: true })
        .click();
      await page
        .getByRole("button", { name: "Plot correction", exact: true })
        .click();
      await ready();
      await child.locator(".detached-detector-heading").waitFor();
      assert.match(
        await child.locator(".detached-detector-heading").innerText(),
        /Mean-normalized.*dimensionless/,
      );
      await child.getByTestId("detector-canvas").hover();
      await expect(
        child.getByTestId("detector-readout").locator('[data-field="Factor"]'),
      ).toBeVisible();
      assert.equal(previewRequests, 1, "Detached preview was calculated twice");
      const readsDuringPreview = profileRequests;
      assert.equal(
        await profile.isVisible(),
        false,
        "Profile is only shown beside a cake, not a correction map",
      );
      await ready();
      assert.equal(profileRequests, readsDuringPreview);

      assert.deepEqual(
        await science(),
        sourceScience,
        "Detached preview changed the scientific session",
      );
      await child
        .getByRole("button", {
          name: "Back from correction preview",
          exact: true,
        })
        .click();
      await child
        .locator(".detached-detector-heading")
        .waitFor({ state: "detached" });
      await child.waitForFunction(
        (max) =>
          document.querySelector('[data-testid="cake-canvas"]')?.dataset
            .intensityMax === max,
        sourceMaximum,
      );
      // Close while a correction is shown: its owner and viewport return intact.
      await page
        .getByRole("button", { name: "Plot correction", exact: true })
        .click();
      await ready();
      await child.locator(".detached-detector-heading").waitFor();
      await child.mouse.move(400, 300);
      await child.mouse.wheel(0, -180);
      await child.waitForTimeout(180);
      const previewX = await child
        .getByTestId("detector-canvas")
        .getAttribute("data-view-x-min");
      await child.close();
      const restoredPreview = page.locator(
        '.correction-preview [data-testid="detector-canvas"]',
      );
      await restoredPreview.waitFor();
      assert.equal(
        await restoredPreview.getAttribute("data-view-x-min"),
        previewX,
      );
      const reopened = page.waitForEvent("popup");
      await page
        .getByRole("button", { name: "Undock detector image", exact: true })
        .click();
      child = await reopened;
      profile = child.getByRole("region", {
        name: "Azimuthal profile",
        exact: true,
      });
      await child.locator(".detached-detector-heading").waitFor();
      assert.equal(
        previewRequests,
        2,
        "Closing/reopening recalculated the correction preview",
      );
      await child
        .getByRole("button", {
          name: "Back from correction preview",
          exact: true,
        })
        .click();
      await child
        .locator(".detached-detector-heading")
        .waitFor({ state: "detached" });
      await child
        .getByRole("button", { name: "Azimuthal profile", exact: true })
        .click();
      await ready();
      await child.getByRole("button", { name: "Image", exact: true }).click();
      await profile.waitFor({ state: "hidden" });
      await ready();
      await page.getByRole("tab", { name: "Image", exact: true }).click();
      await page
        .getByRole("button", { name: "Calibration", exact: true })
        .click();
      await page.getByRole("tab", { name: "Calibrate", exact: true }).click();
      await ready();
      await page
        .getByRole("button", { name: "Rotate image +90°", exact: true })
        .click();
      await ready();
      await checkShape(24, 32);
      assert.equal((await native.invoke("state")).state.calibrated, true);
      await page
        .getByRole("button", {
          name: "Reset image transformations",
          exact: true,
        })
        .click();
      await ready();
      await checkShape(32, 24);
      await page
        .getByRole("button", { name: "Integration", exact: true })
        .click();
      await ready();
      await page.getByLabel("Image source", { exact: true }).selectOption("/c");
      const dialog = page.getByRole("dialog");
      await dialog.waitFor();
      await page.getByRole("button", { name: "Cancel", exact: true }).click();
      await ready();
      await checkShape(32, 24);
      assert.equal(
        (await native.invoke("state")).state.selectedImageSource,
        "/b",
      );
      await page.getByLabel("Image source", { exact: true }).selectOption("/c");
      await dialog.waitFor();
      await page
        .getByRole("button", {
          name: "Open and reset calibration",
          exact: true,
        })
        .click();
      await ready();
      await checkShape(20, 16);
      assert.equal((await native.invoke("state")).state.calibrated, false);
      for (const large of [false, true]) {
        await setInterfaceTextSize(page, large);
        await child.waitForFunction(
          (l) =>
            document.querySelector(".app").dataset.textSize ===
            (l ? "large" : "normal"),
          large,
        );
        await child.setViewportSize({ width: 520, height: 460 });
        await child.waitForTimeout(150);
        const layout = await child
          .getByTestId("detector-canvas")
          .evaluate((c) => ({
            width: innerWidth,
            scroll: document.documentElement.scrollWidth,
            d: { ...c.dataset },
            b: c.getBoundingClientRect().toJSON(),
          }));
        assert.ok(layout.scroll <= layout.width);
        assert.ok(
          layout.b.width > 200 &&
            layout.b.height > 200 &&
            layout.b.right <= layout.width,
        );
        assert.ok(
          await child
            .locator(".app")
            .evaluate((el) => el.getBoundingClientRect().width <= innerWidth),
        );
        const scale =
          +layout.d.plotWidth /
          (+layout.d.viewXMax - +layout.d.viewXMin) /
          (+layout.d.plotHeight / (+layout.d.viewYMax - +layout.d.viewYMin));
        assert.ok(Math.abs(scale - 1) < 0.00001);
        await child.screenshot({
          path: path.join(
            artifacts,
            `${name}-${large ? "larger" : "standard"}-compact.png`,
          ),
        });
      }
      await child
        .getByRole("button", { name: "Dock detector image", exact: true })
        .click();
      await page.getByTestId("detector-canvas").waitFor();
      assert.equal(
        (await native.invoke("state")).state.selectedImageSource,
        "/c",
      );
      assert.deepEqual(errors, []);
      results.push({
        browser: name,
        sourceFrameClamp: true,
        correctionPreview: true,
        correctionBackAndClose: true,
        previewScienceUnchanged: true,
        noDuplicatePreviewCalculation: true,
        retainedCakeQAndProfile: true,
        sharedAzimuth: true,
        resizableProfileAndOuterAxisDrag: true,
        profileOnlyInCake: true,
        detachedProfileBandToggle: true,
        detachedLiveWidthEdgeDrag: true,
        orientation: true,
        calibratedSourceCancel: true,
        sourceReset: true,
        compactTextSizes: ["Standard", "Larger"],
        squarePixels: true,
        errors,
      });
    } finally {
      await browser?.close();
      await native.close();
    }
  }
  await mkdir(artifacts, { recursive: true });
  await writeFile(
    path.join(artifacts, "source-results.json"),
    JSON.stringify(results, null, 2) + "\n",
  );
  console.log(JSON.stringify(results, null, 2));
} finally {
  await rm(temporary, { recursive: true, force: true });
}
