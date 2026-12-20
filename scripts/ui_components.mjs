import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromium, webkit } from "playwright";
import { chromiumOnly } from "./ui_browsers.mjs";
import { verifyPersistentScrollbars } from "./scrollbar_checks.mjs";
import { harnessOutputPath } from "./test_harness_paths.mjs";
import { usePrebuiltHarnesses } from "./test_app_server.mjs";

const desktop = fileURLToPath(new URL("../", import.meta.url));
const artifacts = new URL("../artifacts/ui-components/", import.meta.url);
await mkdir(artifacts, { recursive: true });
// Bundle like the desktop host, including static stylesheet loading.
let bundle = null;
let fixtureHtml;
if (usePrebuiltHarnesses()) {
  fixtureHtml = harnessOutputPath("scripts/ui_fixture.html");
  if (!existsSync(fixtureHtml))
    throw Error(
      `Prebuilt test harness missing at ${fixtureHtml}; run \`node scripts/build_test_harnesses.mjs\` first.`,
    );
} else {
  const { build } = await import("vite");
  const { default: react } = await import("@vitejs/plugin-react");
  const { viteSingleFile } = await import("vite-plugin-singlefile");
  bundle = await mkdtemp(path.join(tmpdir(), "dioptas-ui-components-"));
  await build({
    configFile: false,
    root: desktop,
    plugins: [react(), viteSingleFile()],
    logLevel: "error",
    build: {
      outDir: bundle,
      emptyOutDir: true,
      rollupOptions: { input: path.join(desktop, "scripts/ui_fixture.html") },
    },
  });
  fixtureHtml = path.join(bundle, "scripts/ui_fixture.html");
}
const reports = [];
try {
  for (const [name, engine] of Object.entries(
    chromiumOnly ? { chromium } : { chromium, webkit },
  )) {
    const browser = await engine.launch({
      headless: true,
      // Chromium normally hides every scrollbar in headless screenshots.
      ...(engine === chromium
        ? { ignoreDefaultArgs: ["--hide-scrollbars"] }
        : {}),
    });
    try {
      const page = await browser.newPage({
        viewport: { width: 1280, height: 950 },
      });
      const errors = [];
      page.on("pageerror", (error) => errors.push(error.message));
      await page.goto(pathToFileURL(fixtureHtml).href);
      await page.waitForFunction(() => window.uiFixture);
      for (const large of [false, true]) {
        await page.evaluate((large) => window.uiFixture.render(large), large);
        await page.evaluate(
          () =>
            new Promise((resolve) =>
              requestAnimationFrame(() => requestAnimationFrame(resolve)),
            ),
        );
        // Qualify the painted fixture before inspecting native control styles.
        // Headless WebKit can expose pre-paint SELECT styles with empty inherited
        // custom properties; animation frames alone do not establish a paint.
        // The screenshot is also evidence of the surface these strict assertions
        // inspect. Do not poll expected colors or remount/retry failed controls.
        await page.screenshot({
          path: fileURLToPath(
            new URL(
              `${name}-fields-${large ? "large" : "normal"}.png`,
              artifacts,
            ),
          ),
        });
        const neutral = async (locator) => {
          const styles = await locator.evaluateAll((elements) =>
            elements.map((element) => {
              const style = getComputedStyle(element);
              return {
                label: element.getAttribute("aria-label"),
                type: element.type,
                disabled: element.disabled,
                background: style.backgroundColor,
                border: style.borderTopColor,
                radius: style.borderTopLeftRadius,
                scheme: style.colorScheme,
                font: style.fontSize,
                tag: element.tagName,
                appearance: style.appearance,
              };
            }),
          );
          assert.ok(styles.length);
          for (const style of styles) {
            assert.equal(
              style.background,
              style.disabled ? "rgb(32, 34, 38)" : "rgb(20, 23, 27)",
              JSON.stringify(style),
            );
            assert.equal(style.border, "rgb(65, 72, 79)");
            assert.equal(style.radius, "5px");
            assert.equal(style.scheme, "dark");
            if (style.tag === "SELECT")
              assert.equal(
                style.appearance,
                "none",
                "Shared dropdowns must suppress the native arrow beside the custom chevron",
              );
          }
          return styles;
        };
        await neutral(
          page.locator(
            '[data-field-set] :is(input:not([type="checkbox"]), select, textarea), .data-table :is(input:not([readonly]):not([type="color"]), select)',
          ),
        );
        assert.equal(
          await page
            .getByLabel("Readonly table value")
            .evaluate((el) => getComputedStyle(el).backgroundColor),
          "rgba(0, 0, 0, 0)",
        );
        const checkbox = page.getByLabel("Panel checkbox");
        await checkbox.uncheck();
        assert.equal(await checkbox.isChecked(), false);
        await checkbox.check();
        assert.equal(await checkbox.isChecked(), true);
        await page.getByLabel("Panel dropdown").selectOption("log");
        assert.equal(
          await page.getByLabel("Panel dropdown").inputValue(),
          "log",
        );
        await page
          .getByRole("button", { name: "Focus input ref", exact: true })
          .click();
        assert.equal(
          await page
            .getByLabel("Ref target")
            .evaluate((el) => document.activeElement === el),
          true,
        );
        assert.equal(
          await page
            .getByLabel("Ref target")
            .evaluate((el) => getComputedStyle(el).outlineColor),
          "rgb(135, 147, 159)",
        );
        await page
          .getByRole("button", { name: "Open popup", exact: true })
          .click();
        const popup = page.getByRole("dialog", { name: "Popup", exact: true });
        await neutral(
          popup.locator('input:not([type="checkbox"]), select, textarea'),
        );
        assert.equal(
          await popup.evaluate((el) => getComputedStyle(el).backgroundColor),
          "rgb(32, 34, 38)",
        );
        await popup.getByRole("button", { name: "Close popup" }).click();
        await page
          .getByRole("button", { name: "Open dialog", exact: true })
          .focus();
        await page
          .getByRole("button", { name: "Open dialog", exact: true })
          .press("Enter");
        const dialog = page.getByRole("dialog", {
          name: "Fixture dialog",
          exact: true,
        });
        assert.equal(
          await page
            .getByLabel("Dialog autofocus")
            .evaluate((el) => document.activeElement === el),
          true,
        );
        await neutral(
          dialog.locator(
            '[data-field-set] :is(input:not([type="checkbox"]), select, textarea)',
          ),
        );
        await dialog
          .getByRole("button", { name: "Open nested dialog" })
          .focus();
        await dialog
          .getByRole("button", { name: "Open nested dialog" })
          .press("Enter");
        assert.equal(
          await page
            .getByLabel("Nested autofocus")
            .evaluate((el) => document.activeElement === el),
          true,
        );
        await page.keyboard.press("Escape");
        await page
          .getByRole("dialog", { name: "Nested dialog", exact: true })
          .waitFor({ state: "detached" });
        assert.equal(await dialog.isVisible(), true);
        assert.equal(
          await dialog
            .getByRole("button", { name: "Open nested dialog" })
            .evaluate((el) => document.activeElement === el),
          true,
        );
        await dialog
          .getByRole("heading", { name: "Dialog", exact: true })
          .click();
        assert.equal(
          await dialog.isVisible(),
          true,
          "Clicking dialog padding/content must not dismiss it",
        );
        await page.screenshot({
          path: fileURLToPath(
            new URL(`${name}-${large ? "large" : "normal"}.png`, artifacts),
          ),
        });
        await page.keyboard.press("Escape");
        await dialog.waitFor({ state: "detached" });
        assert.equal(
          await page
            .getByRole("button", { name: "Open dialog", exact: true })
            .evaluate((el) => document.activeElement === el),
          true,
        );
        await page
          .getByRole("button", { name: "Open dialog", exact: true })
          .focus();
        await page
          .getByRole("button", { name: "Open dialog", exact: true })
          .press("Enter");
        await page.mouse.click(2, 2);
        await dialog.waitFor({ state: "detached" });
        await page
          .getByRole("button", { name: "Open dialog", exact: true })
          .focus();
        await page
          .getByRole("button", { name: "Open dialog", exact: true })
          .press("Enter");
        await dialog
          .getByRole("button", { name: "Imperative close", exact: true })
          .click();
        await dialog.waitFor({ state: "detached" });
        const submissions = await page.evaluate(
          () => window.uiFixture.report.submits,
        );
        await page.getByRole("button", { name: "Submit native form" }).click();
        assert.equal(
          await page.evaluate(() => window.uiFixture.report.submits),
          submissions + 1,
        );
        const number = page.getByLabel("Validated number", { exact: true });
        await number.fill("-2");
        await number.press("Enter");
        assert.equal(await number.getAttribute("aria-invalid"), "true");
        await number.press("Escape");
        assert.equal(await number.inputValue(), "2");
        await number.fill("3.5");
        await number.press("Enter");
        await page.waitForFunction(
          () => window.uiFixture.report.commits.at(-1) === 3.5,
        );
        assert.equal(await number.getAttribute("aria-invalid"), "false");
        await page.getByRole("heading", { name: "Panel", exact: true }).hover();
        assert.equal(
          await page
            .getByLabel("Rectangle zoom", { exact: true })
            .evaluate((el) => getComputedStyle(el).backgroundColor),
          "rgba(0, 0, 0, 0)",
        );
        await page
          .getByRole("button", { name: "Show histogram", exact: true })
          .click();
        await page
          .getByRole("button", {
            name: "Detector histogram settings",
            exact: true,
          })
          .click();
        const histogram = page.getByRole("dialog", {
          name: "Detector display settings",
          exact: true,
        });
        assert.equal(await histogram.evaluate((el) => el.tagName), "DIALOG");
        await neutral(
          histogram.locator('input:not([type="checkbox"]), select'),
        );
        await histogram
          .getByLabel("Image scale", { exact: true })
          .selectOption("log");
        assert.equal(
          await histogram
            .getByLabel("Image scale", { exact: true })
            .inputValue(),
          "log",
        );
        await page.screenshot({
          path: fileURLToPath(
            new URL(
              `${name}-histogram-${large ? "large" : "normal"}.png`,
              artifacts,
            ),
          ),
        });
        await page.keyboard.press("Escape");
        await histogram.waitFor({ state: "detached" });
        await page
          .getByRole("button", {
            name: "Detector histogram settings",
            exact: true,
          })
          .click();
        await page.mouse.click(2, 2);
        await histogram.waitFor({ state: "detached" });
        await verifyPersistentScrollbars(
          page,
          fileURLToPath(
            new URL(
              `${name}-scrollbars-${large ? "large" : "normal"}.png`,
              artifacts,
            ),
          ),
        );
      }
      const assertSquareTools = async (buttons) => {
        const styles = await buttons.evaluateAll((nodes) =>
          nodes.map((el) => {
            const r = el.getBoundingClientRect(),
              s = getComputedStyle(el);
            return {
              label: el.ariaLabel,
              width: r.width,
              height: r.height,
              background: s.backgroundColor,
              border: s.borderTopWidth,
              padding: s.paddingLeft,
            };
          }),
        );
        assert.ok(styles.length > 0);
        for (const s of styles) {
          assert.equal(s.width, 24, JSON.stringify(s));
          assert.equal(s.height, 24, JSON.stringify(s));
          assert.equal(s.background, "rgba(0, 0, 0, 0)", JSON.stringify(s));
          assert.equal(s.border, "0px", JSON.stringify(s));
          assert.equal(s.padding, "3px", JSON.stringify(s));
        }
        for (const button of await buttons.all()) {
          await button.hover();
          assert.equal(
            await button.evaluate((el) => getComputedStyle(el).backgroundColor),
            "rgba(0, 0, 0, 0)",
          );
        }
      };
      // Exercise every display title plus the full text-size / detached /
      // orientation matrix without repeating identical ImageIntensity geometry
      // 32 times per browser.
      const histogramCases = [
        ["detector", "horizontal", false, false],
        ["detector", "vertical", false, false],
        ["detector", "horizontal", false, true],
        ["detector", "vertical", false, true],
        ["detector", "horizontal", true, false],
        ["detector", "vertical", true, false],
        ["detector", "horizontal", true, true],
        ["detector", "vertical", true, true],
        ["cake", "horizontal", false, false],
        ["map", "vertical", true, false],
        ["batch", "horizontal", false, true],
      ];
      for (const [display, orientation, large, detached] of histogramCases) {
        await page.evaluate(
          (args) => window.uiFixture.histogram(...args),
          [display, orientation, large, detached],
        );
        await assertSquareTools(page.locator(".intensity-actions button"));
        // Check placement away from edges, then check viewport clamping.
        await page.locator(".image-intensity").evaluate((el) => {
          el.parentElement.style.top = "24px";
          el.parentElement.style.bottom = "auto";
          if (el.dataset.orientation === "vertical") el.style.height = "400px";
        });
        await page.waitForFunction(() => {
          const svg = document.querySelector(".intensity-histogram");
          const horizontal =
            svg.closest(".image-intensity").dataset.orientation ===
            "horizontal";
          const box = svg.getBoundingClientRect();
          return (
            Math.abs(
              horizontal
                ? svg.viewBox.baseVal.width - box.width
                : svg.viewBox.baseVal.height - box.height,
            ) < 1
          );
        });
        const plot = page.locator(".intensity-histogram");
        const plotBounds = await plot.boundingBox();
        const bar = page.getByTestId("intensity-colour-bar");
        const barBox = await bar.boundingBox();
        const limitPrefix = display === "cake" ? "cake-" : "";
        const minLimit = page.getByTestId(`${limitPrefix}intensity-min-limit`);
        const maxLimit = page.getByTestId(`${limitPrefix}intensity-max-limit`);
        const minBox = await minLimit.boundingBox();
        const maxBox = await maxLimit.boundingBox();
        assert.equal(await minLimit.innerText(), "0");
        assert.equal(await maxLimit.innerText(), "100");
        const controlsBox = await page
          .locator(".intensity-basic-controls")
          .boundingBox();
        const gap =
          orientation === "horizontal"
            ? controlsBox.x - barBox.x - barBox.width
            : controlsBox.y - barBox.y - barBox.height;
        assert.ok(gap >= 0 && gap <= 12.1, `${orientation} gap: ${gap}`);
        await page.mouse.move(2, 2);
        await page.waitForFunction((prefix) => {
          const lo = document.querySelector(
            `[data-testid="${prefix}intensity-min-limit"]`,
          );
          const hi = document.querySelector(
            `[data-testid="${prefix}intensity-max-limit"]`,
          );
          return (
            getComputedStyle(lo).opacity === "0" &&
            getComputedStyle(lo).pointerEvents === "none" &&
            getComputedStyle(hi).opacity === "0" &&
            getComputedStyle(hi).pointerEvents === "none"
          );
        }, limitPrefix);
        await page.mouse.move(
          plotBounds.x + plotBounds.width / 2,
          plotBounds.y + plotBounds.height / 2,
        );
        await page.waitForFunction((prefix) => {
          const lo = document.querySelector(
            `[data-testid="${prefix}intensity-min-limit"]`,
          );
          const hi = document.querySelector(
            `[data-testid="${prefix}intensity-max-limit"]`,
          );
          return (
            getComputedStyle(lo).opacity === "1" &&
            getComputedStyle(hi).opacity === "1"
          );
        }, limitPrefix);
        for (const [label, box] of [
          ["min", minBox],
          ["max", maxBox],
        ]) {
          assert.ok(
            box.x >= plotBounds.x - 1 &&
              box.x + box.width <= plotBounds.x + plotBounds.width + 1 &&
              box.y >= plotBounds.y - 1 &&
              box.y + box.height <= plotBounds.y + plotBounds.height + 1,
            `${orientation} ${label} pill must stay inside histogram bounds: ${JSON.stringify({ box, plotBounds })}`,
          );
        }
        if (orientation === "horizontal") {
          assert.ok(
            minBox.x + minBox.width <= maxBox.x,
            `horizontal pills must not overlap: ${JSON.stringify({ minBox, maxBox })}`,
          );
          assert.ok(
            minBox.y >= barBox.y + barBox.height - 1 &&
              maxBox.y >= barBox.y + barBox.height - 1,
            `horizontal pills must stay clear of the colour bar: ${JSON.stringify({ minBox, maxBox, barBox })}`,
          );
        } else {
          assert.ok(
            maxBox.y + maxBox.height <= minBox.y,
            `vertical pills must not overlap: ${JSON.stringify({ maxBox, minBox })}`,
          );
        }
        const title = display[0].toUpperCase() + display.slice(1);
        const settings = page.getByRole("dialog", {
          name: `${title} display settings`,
          exact: true,
        });
        await maxLimit.click();
        await settings.waitFor();
        const maxLabel =
          display === "detector"
            ? "Maximum intensity"
            : `${title} maximum intensity`;
        const maxInput = settings.getByLabel(maxLabel, { exact: true });
        assert.equal(
          await maxInput.evaluate((el) => document.activeElement === el),
          true,
          "Clicking the max limit readout must focus Maximum intensity input",
        );
        await page.keyboard.press("Escape");
        await settings.waitFor({ state: "detached" });
        const plotBoxForWheel = await plot.boundingBox();
        const minBeforeWheel = await page
          .getByRole("slider", {
            name:
              display === "detector"
                ? "Lower intensity handle"
                : `${title} lower intensity handle`,
            exact: true,
          })
          .getAttribute("aria-valuemin");
        await page.mouse.move(
          plotBoxForWheel.x + plotBoxForWheel.width / 2,
          plotBoxForWheel.y + plotBoxForWheel.height / 2,
        );
        await page.mouse.wheel(0, -180);
        await page.waitForTimeout(80);
        const minAfterZoomIn = await page
          .getByRole("slider", {
            name:
              display === "detector"
                ? "Lower intensity handle"
                : `${title} lower intensity handle`,
            exact: true,
          })
          .getAttribute("aria-valuemin");
        assert.ok(
          Number(minAfterZoomIn) > Number(minBeforeWheel),
          "Histogram wheel zoom in must narrow the visible axis range",
        );
        await page.mouse.wheel(0, 600);
        await page.waitForTimeout(80);
        const minAfterZoomOut = await page
          .getByRole("slider", {
            name:
              display === "detector"
                ? "Lower intensity handle"
                : `${title} lower intensity handle`,
            exact: true,
          })
          .getAttribute("aria-valuemin");
        assert.ok(
          Math.abs(Number(minAfterZoomOut) - Number(minBeforeWheel)) < 1e-6,
          "Histogram wheel zoom out must reset to full range",
        );
        const position =
          orientation === "horizontal" ? { x: 60, y: 32 } : { x: 20, y: 60 };
        const before = await page
          .getByRole("slider")
          .evaluateAll((nodes) =>
            nodes.map((el) => el.getAttribute("aria-valuenow")),
          );
        const plotBox = await plot.boundingBox();
        await plot.click({ button: "right", position });
        const dialogBox = await settings.boundingBox();
        assert.ok(Math.abs(dialogBox.x - plotBox.x - position.x) < 1);
        assert.ok(Math.abs(dialogBox.y - plotBox.y - position.y) < 1);
        await page.keyboard.press("Escape");
        await settings.waitFor({ state: "detached" });
        assert.equal(
          await plot.evaluate((el) => document.activeElement === el),
          true,
        );
        assert.deepEqual(
          await page
            .getByRole("slider")
            .evaluateAll((nodes) =>
              nodes.map((el) => el.getAttribute("aria-valuenow")),
            ),
          before,
          "Right-click must preserve intensity limits",
        );
        await bar.click({ button: "right" });
        await page.getByRole("listbox").waitFor();
        assert.equal(await settings.count(), 0);
        await page.keyboard.press("Escape");
        if (display === "detector" && !detached && !large) {
          await page.evaluate(() => document.activeElement?.blur?.());
          await page.mouse.move(2, 2);
          await page.waitForFunction(
            (prefix) =>
              getComputedStyle(
                document.querySelector(
                  `[data-testid="${prefix}intensity-min-limit"]`,
                ),
              ).opacity === "0",
            limitPrefix,
          );
          await page.screenshot({
            path: fileURLToPath(
              new URL(
                `${name}-histogram-${orientation}-compact.png`,
                artifacts,
              ),
            ),
          });
          await page.mouse.move(
            plotBounds.x + plotBounds.width / 2,
            plotBounds.y + plotBounds.height / 2,
          );
          await page.waitForFunction(
            (prefix) =>
              getComputedStyle(
                document.querySelector(
                  `[data-testid="${prefix}intensity-min-limit"]`,
                ),
              ).opacity === "1",
            limitPrefix,
          );
          await page.screenshot({
            path: fileURLToPath(
              new URL(`${name}-histogram-${orientation}-hover.png`, artifacts),
            ),
          });
          await page.locator(".image-intensity").evaluate((el) => {
            el.parentElement.style.left = `${innerWidth - 100}px`;
            el.parentElement.style.top = `${innerHeight - 100}px`;
          });
          await plot.click({ button: "right", position });
          await settings.waitFor({ state: "visible" });
          const clamped = await settings.boundingBox();
          assert.ok(
            clamped.x >= 7.9 && clamped.y >= 7.9,
            JSON.stringify(clamped),
          );
          assert.ok(clamped.x + clamped.width <= 1272.1);
          assert.ok(clamped.y + clamped.height <= 942.1);
          await page.keyboard.press("Escape");
          await settings.waitFor({ state: "detached" });
        }
        assert.equal(
          await page
            .locator(".image-intensity")
            .evaluate((el) => getComputedStyle(el).backgroundColor),
          "rgba(0, 0, 0, 0)",
        );
      }
      await page.evaluate(() => window.uiFixture.icons());
      await assertSquareTools(page.locator("main button"));
      assert.deepEqual(errors, []);
      reports.push({
        browser: name,
        passed: true,
        checks: [
          "shared field/surface colors at both text sizes",
          "table and detached-editor fields",
          "portals",
          "checkbox and select input",
          "forwarded refs and focus",
          "native form submit",
          "controlled and nested dialogs",
          "Escape/backdrop dismissal and restored focus",
          "scientific draft validation/commit/cancel",
          "transparent plot selectors",
          "square transparent icons and histogram controls in all four displays, both orientations, main/detached surfaces and text sizes",
          "persistent idle scrollbars and reserved content space in both axes at both text sizes",
          "native histogram settings dialog, display edits, Escape and backdrop dismissal",
          "compact histogram spacing, right-click settings at pointer with viewport clamping and focus return; colour-bar right-click still opens palettes",
        ],
      });
      console.log(
        `${name}: shared controls, fields, dialogs, portals and scientific edits passed`,
      );
    } finally {
      await browser.close();
    }
  }
  await writeFile(
    new URL("report.json", artifacts),
    JSON.stringify(reports, null, 2),
  );
} finally {
  if (bundle) await rm(bundle, { recursive: true, force: true });
}
