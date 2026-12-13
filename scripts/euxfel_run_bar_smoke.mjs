// Exercise the real bar and transport subscriptions using deterministic server replies.
import assert from "node:assert/strict";
import { createServer } from "vite";
import react from "@vitejs/plugin-react";
import { chromium, webkit } from "playwright";
import { withWebkit } from "./ui_browsers.mjs";

const server = await createServer({
  configFile: false,
  cacheDir: process.env.DIOPTAS_VITE_CACHE_DIR,
  plugins: [
    react(),
    {
      name: "bar-test",
      transform(code, id) {
        if (id.endsWith("/src/webTransport.ts"))
          return code + "\nexport {publishLiveViewContext,publishEuxfelState};";
      },
      configureServer(vite) {
        vite.middlewares.use("/bar", async (_, res) => {
          res.setHeader("Content-Type", "text/html");
          res.end(
            await vite.transformIndexHtml(
              "/bar.html",
              `<!doctype html><div class="app"></div><script type="module">
 import React from "react";
 import {createRoot} from "react-dom/client";
 import {EuxfelRunBar} from "/src/EuxfelRunBar.tsx";
 import * as transport from "/src/webTransport.ts";
 import "/src/style.css";
 import "/src/surfaces.css";
 import "/src/navigation.css";
 window.__DIOPTAS_WEB__={euxfel:true};
 window.transport=transport;
 createRoot(document.querySelector(".app")).render(React.createElement(EuxfelRunBar));
 </script>`,
            ),
          );
        });
      },
    },
  ],
  server: { host: "127.0.0.1", port: 0 },
});
await server.listen();
try {
  for (const [name, engine] of [
    ["chromium", chromium],
    ...withWebkit(webkit),
  ]) {
    const browser = await engine.launch();
    try {
      const page = await browser.newPage();
      page.setDefaultTimeout(6000);
      page.on("pageerror", (err) => console.error(err.message));
      await page.goto(server.resolvedUrls.local[0] + "bar");
      await page.waitForFunction(() => window.transport);
      await page.clock.setFixedTime(new Date("2026-04-04T10:00:10Z"));
      await page.evaluate(() => {
        const run = {
          proposal: 11658,
          run: 124,
          data: "all",
          label: "r0124",
          trainId: 123456780,
          pulseIndex: 1,
          pulsesInTrain: 1,
          shotIndex: 2,
          totalShots: 3,
          frame: 19,
          frames: 240,
          prevShotFrame: 10,
          nextShotFrame: 34,
          pulseMode: "step",
          pulsePicker: { enabled: true, offset: 0, window: 1, channel: "PPU" },
          pulsePickerChannels: ["PPU"],
          autoDark: { enabled: true, frames: 5, usedFrames: 5 },
          selectedSource: "VAREX",
          sources: [
            { category: "xrd", dataset: "VAREX", label: "Varex 1" },
            { category: "xrd", dataset: "JF", label: "Jungfrau" },
          ],
          siblingRuns: [{ name: "r0124", run: 124 }],
          hasPrevRun: true,
          hasNextRun: false,
        };
        const t = window.transport;
        window.actions = [];
        window.run = run;
        window.show = (live, overrides = {}, source = {}, cfg = 1) => {
          const receivedMs = Date.now() - 10000;
          t.publishLiveViewContext({
            configIndex: cfg,
            configContext: cfg + 10,
            projectKey: "test",
            isLiveImage: live,
            rememberedRuns: { 1: { ...run, ...window.runOverride } },
            liveStream: {
              active: true,
              connected: true,
              paused: !live,
              status: "live",
              configSources: { [cfg]: "VAREX", [1 - cfg]: "JF" },
              playbackLinked: true,
              sources: ["VAREX", "JF"],
              trainId: 123456780,
              rateHz: 0,
              bufferCount: 4,
              maxFrames: 50,
              bufferIndex: 1,
              endpoint: "tcp://detector:4501",
              configDarks: {
                [cfg]: {
                  enabled: false,
                  usedFrames: 5,
                  basis: "pre-shot",
                  label: "r0123",
                  run: 123,
                  proposal: 11658,
                },
              },
              sourceViews: {
                VAREX: {
                  index: live ? 1 : 0,
                  count: 1,
                  unseen: live ? 0 : 1,
                  trainId: 123456782,
                  receivedMs,
                  latestTrainId: 123456788,
                  latestReceivedMs: receivedMs + 5000,
                  ...source,
                },
                JF: { unseen: 3 },
              },
              ...overrides,
            },
          });
          t.publishEuxfelState(live ? null : run);
        };
        t.registerServerFileChooser(async () => {
          window.browsed = true;
          return null;
        });
        t.registerEuxfelExecutor(async (action, payload) => {
          window.actions.push({ action, ...payload });
          if (action === "euxfel_poll_latest") {
            await new Promise((resolve) => {
              window.finishAuto = resolve;
            });
            window.show(false);
          }
          if (action === "euxfel_open_run") window.show(false);
          else if (action === "live_stream_control") {
            const { liveStream, isLiveImage, configIndex } =
              t.getLiveViewContext();
            if (payload.operation === "set_playback_linked")
              window.show(isLiveImage, {
                playbackLinked: payload.enabled,
                paused: liveStream.paused,
              });
            else if (payload.operation === "pause")
              window.show(isLiveImage, { paused: true });
            else if (payload.operation === "resume")
              window.show(
                !!liveStream.sourceViews.VAREX.count,
                { paused: false, connected: liveStream.connected },
                liveStream.sourceViews.VAREX.count
                  ? {}
                  : { count: 0, index: 0, unseen: 0 },
                configIndex,
              );
          }
          return { ok: true };
        });
        window.show(false);
      });
      const bar = page.locator(".euxfel-run-bar");
      const button = (name) => bar.getByRole("button", { name, exact: true });
      const last = () => page.evaluate(() => window.actions.at(-1));
      const layout = () =>
        bar.evaluate((e) => [
          e.offsetHeight,
          e.scrollWidth - e.clientWidth,
          ...[
            ".euxfel-switch",
            ".euxfel-actions button",
            ".euxfel-settings-btn",
          ].map((s) => e.querySelector(s).getBoundingClientRect().left),
        ]);
      const checkSwitch = async () => {
        const [runs, live, overflow] = await bar
          .locator(".euxfel-switch")
          .evaluate((group) => {
            const [a, b] = group.querySelectorAll("button");
            return [
              a.offsetWidth,
              b.offsetWidth,
              b.scrollWidth - b.clientWidth,
            ];
          });
        assert.ok(
          Math.abs(runs - live) <= 1,
          "Runs and Live must have equal width",
        );
        assert.ok(overflow <= 1, "Live badge must fit");
      };
      await bar.waitFor();
      await page.evaluate(() =>
        window.show(true, { configSources: { 0: "JF" }, selectedSource: "JF" }),
      );
      await bar.waitFor({ state: "hidden" });
      await page.evaluate(() =>
        window.show(false, {
          configSources: { 0: "JF" },
          selectedSource: "JF",
        }),
      );
      await bar.waitFor();
      assert.equal(await bar.locator(".euxfel-switch").count(), 0);
      await page.evaluate(() =>
        window.show(false, { connected: false, sourceViews: {} }),
      );
      await button("Live").waitFor();
      assert.ok(await button("Live").isDisabled());
      await page.evaluate(() => window.show(false));
      await bar.locator(".euxfel-unseen").waitFor();
      for (const width of [1440, 1280, 1000]) {
        await page.setViewportSize({ width, height: 800 });
        for (const size of ["normal", "large"]) {
          await page
            .locator(".app")
            .evaluate((e, s) => (e.dataset.textSize = s), size);
          const runs = await layout();
          await checkSwitch();
          const visible = await button("Average").evaluate(
            (e) =>
              e.getBoundingClientRect().right <=
              e.closest(".euxfel-middle").getBoundingClientRect().right + 1,
          );
          assert.ok(visible, `Average clipped at ${width} ${size}`);
          assert.equal(runs[1], 0);
          assert.equal(await bar.locator(".euxfel-unseen").innerText(), "1");
          await button("Live").hover();
          assert.match(
            await button("Live").getAttribute("title"),
            /Latest train 123456788 · received 5s ago/,
          );
          await button("Live").click();
          await button("Pause").waitFor();
          await bar.getByText("Following").waitFor();
          assert.deepEqual(await last(), {
            action: "live_stream_control",
            operation: "resume",
            configuration_index: 1,
          });
          assert.deepEqual(await layout(), runs);
          await checkSwitch();
          assert.match(await bar.innerText(), /Train 123456782/);
          assert.match(await bar.innerText(), /Received 10s ago/);
          assert.doesNotMatch(await bar.innerText(), /Hz|tcp:/);
          assert.equal(
            await button("Dark").getAttribute("aria-pressed"),
            "false",
          );
          await button("Runs").click();
          await button("EuXFEL run settings").waitFor();
          const restored = await last();
          assert.equal(restored.action, "euxfel_open_run");
          assert.equal(restored.frame, 19);
          assert.equal(restored.source, "VAREX");
          assert.equal(restored.pulsePicker.channel, "PPU");
          assert.equal(restored.autoDark.enabled, true);
          assert.equal(restored.pulseMode, "step");
        }
      }
      await button("Auto").click();
      await page.waitForFunction(() => window.finishAuto);
      await button("Live").click();
      assert.equal((await last()).action, "euxfel_poll_latest");
      await page.evaluate(() => window.finishAuto());
      await button("Pause").click();
      await button("Play").waitFor();
      await bar.getByText("Paused", { exact: true }).waitFor();
      const link = button("Link detector playback");
      assert.equal(await link.getAttribute("aria-pressed"), "true");
      await link.click();
      assert.equal((await last()).operation, "set_playback_linked");
      assert.equal(await link.getAttribute("aria-pressed"), "false");
      await link.click();
      assert.equal(await link.getAttribute("aria-pressed"), "true");
      await button("Play").click();
      assert.deepEqual(await last(), {
        action: "live_stream_control",
        configuration_index: 1,
        operation: "resume",
      });
      await button("Pause").waitFor();
      await bar.getByText("Following").waitFor();
      await page.evaluate(() =>
        window.show(true, { paused: true }, { index: 2, count: 3, unseen: 1 }),
      );
      await button("Previous buffered frame").click();
      assert.deepEqual(await last(), {
        action: "live_stream_control",
        operation: "step_frame",
        direction: -1,
        configuration_index: 1,
      });
      await button("Next buffered frame").click();
      assert.equal((await last()).direction, 1);
      await button("Latest").click();
      assert.equal((await last()).operation, "resume");
      await page.evaluate(() =>
        window.show(true, {
          playbackView: { count: 2, index: 2, waitingFor: ["JF"] },
        }),
      );
      await bar.getByText("Waiting for JF").waitFor();
      await bar.getByText("2/2", { exact: true }).waitFor();
      await button("Live settings").click();
      await page.getByText("tcp://detector:4501").waitFor();
      await page.keyboard.press("Escape");
      await page.evaluate(() =>
        window.show(
          true,
          { paused: true, status: "reconnecting" },
          { index: 0, evicted: true },
        ),
      );
      await bar.getByText("Outside buffer").waitFor();
      await bar.getByText("Reconnecting").waitFor();
      await page.evaluate(() =>
        window.show(
          true,
          { paused: true, bufferCount: 0 },
          { index: 0, count: 0, evicted: true },
        ),
      );
      await bar.getByText("Train 123456782").waitFor();
      assert.equal(await button("Dark").isDisabled(), true);
      assert.equal(await button("Latest").isDisabled(), true);
      assert.doesNotMatch(await bar.innerText(), /Waiting for first shot/);
      // A reconnect or another detector following must never block a buffered shot.
      await page.evaluate(() =>
        window.show(
          false,
          { paused: false },
          { count: 1, index: 1, unseen: 0 },
        ),
      );
      await button("Live").click();
      await button("Pause").waitFor();
      await page.evaluate(() =>
        window.show(false, {}, { count: 0, unseen: 0 }),
      );
      await button("Live").click();
      await bar.getByText(/Waiting for first shot/).waitFor();
      assert.equal(await button("Runs").getAttribute("aria-pressed"), "true");
      await button("Cancel").click();
      assert.equal((await last()).operation, "pause");
      assert.equal((await last()).configuration_index, 1);
      await button("Cancel").waitFor({ state: "hidden" });
      await page.evaluate(() =>
        window.show(true, { connected: false, status: "buffered" }, {}, 2),
      );
      await bar.getByText(/Offline/).waitFor();
      await button("Runs").click();
      await page.waitForFunction(() => window.browsed);
      // Switch to a Varex run without a dark. Do not select the newest
      // run just because its detector happens to have the same dimensions.
      await page.evaluate(() => {
        window.runOverride = { run: 508 };
        window.show(false, { configDarks: {} }, { unseen: 125 });
      });
      await bar.getByText("99+").waitFor();
      await checkSwitch();
      await page.evaluate(() => window.show(true, { configDarks: {} }));
      await page.waitForFunction(() => window.actions.at(-1)?.silent === true);
      assert.deepEqual(await last(), {
        action: "euxfel_live_dark",
        operation: "load_latest",
        enabled: true,
        configuration_index: 1,
        proposal: 11658,
        run: 508,
        latest: false,
        frames: 5,
        data: "all",
        source: "VAREX",
        silent: true,
      });
      await button("Live settings").click();
      const dialog = page.getByRole("dialog", { name: "Live settings" });
      await dialog.getByRole("button", { name: "Use r0508 dark" }).click();
      assert.equal((await last()).run, 508);
      assert.equal((await last()).latest, false);
      await dialog.getByRole("button", { name: "Use latest run" }).click();
      assert.equal((await last()).latest, true);
      assert.equal((await last()).run, undefined);
      await dialog.getByRole("button", { name: "Capture from buffer" }).click();
      assert.equal((await last()).operation, "capture_live_dark");
      await page.keyboard.press("Escape");
      await page.evaluate(() => {
        window.runOverride = { run: 509 };
        window.show(true, {
          configDarks: {
            1: {
              label: "r0508",
              run: 508,
              proposal: 11658,
              enabled: true,
              usedFrames: 5,
              basis: "pre-shot",
            },
          },
        });
      });
      await page.waitForFunction(() => window.actions.at(-1)?.run === 509);
      assert.equal((await last()).latest, false);
      await page.evaluate(() => {
        window.runOverride = { run: 510 };
        window.show(true, {
          configDarks: {
            1: {
              label: "live (3f)",
              run: null,
              enabled: true,
              usedFrames: 3,
              basis: "live-buffer",
            },
          },
        });
      });
      await bar.getByText("Dark live (3f)").waitFor();
      assert.equal((await last()).run, 509);
      console.log(name, "EuXFEL Runs/Live controls passed");
    } finally {
      await browser.close();
    }
  }
} finally {
  await server.close();
}
