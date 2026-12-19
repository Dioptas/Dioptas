// Full-app Rust + Vite + Playwright E2E regression test for live ZeroMQ streaming.
import assert from "node:assert/strict";
import net from "node:net";
import { mkdtemp, writeFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { createServer } from "vite";
import { chromium, webkit } from "playwright";
import { nativeClient, root } from "./native_backend_client.mjs";
import { withWebkit } from "./ui_browsers.mjs";

function encodeMsgpackStr(s) {
  const utf8 = Buffer.from(s, "utf8");
  if (utf8.length <= 31)
    return Buffer.concat([Buffer.from([0xa0 | utf8.length]), utf8]);
  if (utf8.length <= 255)
    return Buffer.concat([Buffer.from([0xd9, utf8.length]), utf8]);
  const hdr = Buffer.alloc(3);
  hdr[0] = 0xda;
  hdr.writeUInt16BE(utf8.length, 1);
  return Buffer.concat([hdr, utf8]);
}

function encodeMsgpackUint(n) {
  if (n < 128) return Buffer.from([n]);
  if (n <= 0xff) return Buffer.from([0xcc, n]);
  if (n <= 0xffff) {
    const b = Buffer.alloc(3);
    b[0] = 0xcd;
    b.writeUInt16BE(n, 1);
    return b;
  }
  const b = Buffer.alloc(5);
  b[0] = 0xce;
  b.writeUInt32BE(n, 1);
  return b;
}

function encodeMsgpackArray(arr) {
  const hdr = Buffer.from([0x90 | arr.length]);
  return Buffer.concat([hdr, ...arr.map(encodeMsgpackValue)]);
}

function encodeMsgpackMap(obj) {
  const entries = Object.entries(obj);
  const hdr = Buffer.from([0x80 | entries.length]);
  const parts = [hdr];
  for (const [k, v] of entries) {
    parts.push(encodeMsgpackStr(k), encodeMsgpackValue(v));
  }
  return Buffer.concat(parts);
}

function encodeMsgpackValue(v) {
  if (typeof v === "string") return encodeMsgpackStr(v);
  if (typeof v === "number") return encodeMsgpackUint(v);
  if (Array.isArray(v)) return encodeMsgpackArray(v);
  if (v && typeof v === "object") return encodeMsgpackMap(v);
  throw new Error(`Unsupported msgpack test value: ${typeof v}`);
}

function zmtpFrame(flags, body) {
  if (body.length <= 255) {
    return Buffer.concat([Buffer.from([flags & ~0x02, body.length]), body]);
  }
  const hdr = Buffer.alloc(9);
  hdr[0] = flags | 0x02;
  hdr.writeBigUInt64BE(BigInt(body.length), 1);
  return Buffer.concat([hdr, body]);
}

function encodeZmtpReady(socketType) {
  const props = Buffer.concat([
    Buffer.from([5]),
    Buffer.from("READY"),
    Buffer.from([11]),
    Buffer.from("Socket-Type"),
    Buffer.from([0, 0, 0, socketType.length]),
    Buffer.from(socketType),
  ]);
  return zmtpFrame(0x04, props);
}

function makeFloat32Plane(val) {
  const buf = Buffer.alloc(8 * 8 * 4);
  for (let i = 0; i < 64; i++) buf.writeFloatLE(val + (i % 5), i * 4);
  return buf;
}

function encodeKbTrain(trainId, baseVal, varexOffset = 0) {
  const h1 = encodeMsgpackMap({
    source: "DET/A:xtdf",
    content: "array",
    path: "image.data",
    dtype: "float32",
    shape: [8, 8],
    metadata: { "timestamp.tid": trainId },
  });
  const p1 = makeFloat32Plane(baseVal);
  const h2 = encodeMsgpackMap({
    source: varexOffset ? "VAREX/B:xtdf" : "DET/B:xtdf",
    content: "array",
    path: "image.data",
    dtype: "float32",
    shape: [8, 8],
    metadata: { "timestamp.tid": trainId + varexOffset },
  });
  const p2 = makeFloat32Plane(baseVal + 100);
  return Buffer.concat([
    zmtpFrame(0x01, Buffer.alloc(0)),
    zmtpFrame(0x01, h1),
    zmtpFrame(0x01, p1),
    zmtpFrame(0x01, h2),
    zmtpFrame(0x00, p2),
  ]);
}

async function startMockZmtpRepServer(varexOffset = 0, shots = null) {
  const sockets = new Set();
  let seq = 0;
  const server = net.createServer((socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
    let buf = Buffer.alloc(0);
    let state = "greeting";
    let pendingTimer = null;

    const greeting = Buffer.alloc(64);
    greeting[0] = 0xff;
    greeting[9] = 0x7f;
    greeting[10] = 3;
    greeting[11] = 0;
    Buffer.from("NULL").copy(greeting, 12);
    socket.write(greeting);

    const tryConsumeFrame = () => {
      if (buf.length < 2) return null;
      const flags = buf[0];
      let len = buf[1];
      let hdrLen = 2;
      if ((flags & 0x02) !== 0) {
        if (buf.length < 9) return null;
        len = Number(buf.readBigUInt64BE(1));
        hdrLen = 9;
      }
      if (buf.length < hdrLen + len) return null;
      const body = buf.subarray(hdrLen, hdrLen + len);
      buf = buf.subarray(hdrLen + len);
      return { flags, body };
    };

    const reqParts = [];
    socket.on("data", (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      if (state === "greeting") {
        if (buf.length < 64) return;
        buf = buf.subarray(64);
        state = "ready";
      }
      if (state === "ready") {
        const frame = tryConsumeFrame();
        if (!frame) return;
        socket.write(encodeZmtpReady("REP"));
        state = "serving";
      }
      while (state === "serving") {
        const frame = tryConsumeFrame();
        if (!frame) break;
        if ((frame.flags & 0x04) !== 0) continue;
        reqParts.push(frame.body);
        if ((frame.flags & 0x01) === 0) {
          reqParts.length = 0;
          const mySeq = ++seq;
          if (shots) {
            const shot = shots[mySeq - 1];
            if (shot)
              void shot.then((tid) => {
                if (!socket.destroyed)
                  socket.write(encodeKbTrain(tid, mySeq * 10, varexOffset));
              });
            continue;
          }
          const delayMs = mySeq <= 2 ? 0 : 120;
          pendingTimer = setTimeout(() => {
            if (!socket.destroyed) {
              // Space shifted events apart to avoid an exact ID in another shot.
              const tid = 9000 + mySeq * (varexOffset ? 6 : 1);
              socket.write(encodeKbTrain(tid, mySeq * 10, varexOffset));
            }
          }, delayMs);
        }
      }
    });
    socket.on("close", () => {
      if (pendingTimer) clearTimeout(pendingTimer);
    });
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  return {
    endpoint: `tcp://127.0.0.1:${address.port}`,
    close: async () => {
      for (const s of sockets) s.destroy();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

async function writeTestImage(data_path) {
  const header = Buffer.from(
    "{'descr': '<f4', 'fortran_order': False, 'shape': (8, 8), }".padEnd(117) +
      "\n",
  );
  const prefix = Buffer.from([
    0x93,
    0x4e,
    0x55,
    0x4d,
    0x50,
    0x59,
    1,
    0,
    header.length,
    0,
  ]);
  await writeFile(
    data_path,
    Buffer.concat([prefix, header, makeFloat32Plane(42)]),
  );
}

// The sender emits exactly once, after a disk frame has been committed.
// No subsequent packet can trigger a catch-up display.
async function checkSingleShot() {
  const dir = await mkdtemp(join(tmpdir(), "dioptas-shot-"));
  const native = nativeClient();
  let fire;
  const mock = await startMockZmtpRepServer(0, [
    new Promise((resolve) => {
      fire = () => resolve(9001);
    }),
  ]);
  try {
    const data_path = join(dir, "run.npy");
    await writeTestImage(data_path);
    const source = "DET/A:xtdf::image.data";
    const connected = await native.invoke("live_stream_connect", {
      endpoint: mock.endpoint,
      selected_source: source,
    });
    assert.ok(connected.ok, connected.error);
    const disk = {
      data_path,
      display_path: "p011658 / r0124",
      frame: 7,
      frames: 10,
      sources: [],
      selected_source: "disk",
    };
    const run = await native.invoke("open_external_frame", disk);
    assert.ok(run.ok, run.error);
    assert.equal(run.state.liveStream.paused, true);
    fire();
    let poll;
    for (let i = 0; i < 100; i++) {
      await delay(20);
      poll = await native.invoke("live_stream_poll", {});
      assert.equal(poll.unchanged, true);
      if (poll.liveStream.sourceViews[source]?.unseen) break;
    }
    assert.equal(poll.liveStream.sourceViews[source]?.unseen, 1);
    const resumed = await native.invoke("live_stream_control", {
      operation: "resume",
      configuration_index: 0,
    });
    assert.ok(resumed.ok, resumed.error);
    assert.equal(resumed.state.liveStream.sourceViews[source].trainId, 9001);
    assert.equal(resumed.state.liveStream.receivedCount, 1);
    assert.match(resumed.state.imagePath, /^zmq:\/\//);
    // Reconnecting to the same silent endpoint must leave Runs selectable
    // and keep the original shot available without a second packet.
    const receipt = resumed.state.liveStream.sourceViews[source].receivedMs;
    const reopened = await native.invoke("open_external_frame", disk);
    assert.ok(reopened.ok, reopened.error);
    await native.invoke("live_stream_disconnect", { clear_buffer: false });
    const again = await native.invoke("live_stream_connect", {
      endpoint: mock.endpoint,
      selected_source: source,
    });
    assert.equal(again.state.liveStream.paused, true);
    assert.equal(again.state.imagePath, disk.display_path);
    assert.equal((await native.invoke("live_stream_poll", {})).unchanged, true);
    const replay = await native.invoke("live_stream_control", {
      operation: "resume",
      configuration_index: 0,
    });
    assert.equal(
      replay.state.liveStream.sourceViews[source].receivedMs,
      receipt,
    );
    assert.equal(replay.state.imagePath, resumed.state.imagePath);
    const cleared = await native.invoke("live_stream_control", {
      operation: "clear_buffer",
    });
    assert.equal(cleared.state.imagePath, resumed.state.imagePath);
    assert.equal(cleared.state.liveStream.sourceViews[source].trainId, 9001);
    assert.equal(cleared.state.liveStream.sourceViews[source].evicted, true);
    console.log("Single shot received during Runs and displayed on resume");
  } finally {
    await native.close();
    await mock.close();
    await rm(dir, { recursive: true, force: true });
  }
}
// The second primary exposure shares an exact train ID with the first Varex
// plane. A ring ordered by first arrival of any detector returns 9001 here.
async function checkOverlappingShots() {
  const mock = await startMockZmtpRepServer(2, [
    Promise.resolve(9001),
    Promise.resolve(9003),
  ]);
  const native = nativeClient();
  try {
    const source = "DET/A:xtdf::image.data";
    const connected = await native.invoke("live_stream_connect", {
      endpoint: mock.endpoint,
      selected_source: source,
    });
    assert.ok(connected.ok, connected.error);
    await native.invoke("live_stream_control", {
      operation: "pause",
      configuration_index: 0,
    });
    let view;
    for (let i = 0; i < 100; i++) {
      await delay(20);
      const poll = await native.invoke("live_stream_poll", {});
      view = poll.liveStream.sourceViews[source];
      if (view?.count === 2) break;
    }
    assert.equal(view.count, 2);
    assert.equal(view.latestTrainId, 9003);
    const control = async (operation, direction) => {
      const result = await native.invoke("live_stream_control", {
        operation,
        direction,
        configuration_index: 0,
      });
      assert.ok(result.ok, result.error);
      return result.state.liveStream.sourceViews[source];
    };
    const displayed = await control("resume");
    assert.equal(displayed.trainId, 9003);
    assert.equal(displayed.unseen, 0);
    assert.equal((await control("step_frame", -1)).trainId, 9001);
    assert.equal((await control("step_frame", 1)).trainId, 9003);
    console.log("Overlapping Varex and primary train IDs preserve frame order");
  } finally {
    await native.close();
    await mock.close();
  }
}

await checkSingleShot();
await checkOverlappingShots();

const server = await createServer({
  root,
  server: { host: "127.0.0.1", port: 0 },
});
await server.listen();

try {
  for (const [name, engine] of [
    ["chromium", chromium],
    ...withWebkit(webkit),
  ]) {
    const zmqMock = await startMockZmtpRepServer();
    const native = nativeClient();
    const browser = await engine.launch({ headless: true });
    try {
      const errors = [];
      let pollCount = 0;
      const page = await browser.newPage({
        viewport: { width: 1440, height: 1000 },
      });
      page.on("pageerror", (e) => errors.push(e.message));
      await page.exposeFunction("__liveInvoke", async (action, payload) => {
        if (action === "live_stream_poll") pollCount++;
        return native.browserResult(await native.invoke(action, payload));
      });
      await page.addInitScript(() => {
        window.pywebview = {
          api: { invoke: (a, p) => window.__liveInvoke(a, p) },
        };
      });
      await page.goto(server.resolvedUrls.local[0]);

      const button = (label) =>
        page.getByRole("button", { name: label, exact: true });
      const tab = (label) =>
        page.getByRole("tab", { name: label, exact: true });

      await button("Integration").click();
      await tab("Image").waitFor();
      await tab("Image").click();

      // Stream… is hidden by default until enabled in Settings -> General
      const streamTrigger = button("Live ZeroMQ stream…");
      assert.equal(await streamTrigger.count(), 0);
      await button("Settings").click();
      const streamToggle = page.getByRole("switch", {
        name: "Show live stream control",
      });
      await streamToggle.waitFor({ state: "visible" });
      await streamToggle.click();
      await button("Close settings").click();

      // Stream… sits beside Folder… at the top image row rather than beside File Info
      await streamTrigger.waitFor({ state: "visible" });
      const folderBox = await button("Choose image folder").boundingBox();
      const streamBox = await streamTrigger.boundingBox();
      assert.ok(
        folderBox &&
          streamBox &&
          Math.abs(
            folderBox.y +
              folderBox.height / 2 -
              (streamBox.y + streamBox.height / 2),
          ) <= 2,
        `${name}: Stream… should align beside Folder… on the top file row`,
      );
      await streamTrigger.click();
      const dialog = page.getByRole("dialog", { name: "Live ZeroMQ Stream" });
      await dialog.waitFor({ state: "visible" });

      // Portal isolation & invalid endpoint alert (custom styled error, not browser HTML5 tooltip)
      const endpointInput = dialog.getByLabel("ZeroMQ endpoint");
      await endpointInput.fill("http://bad-scheme");
      await dialog.getByRole("button", { name: "Connect" }).click();
      const errorAlert = dialog.getByRole("alert");
      await errorAlert.waitFor({ state: "visible" });
      assert.match(await errorAlert.textContent(), /tcp:\/\//);

      // Metro option is supported (SUB + metropc wire protocol) and keeps Connect enabled
      const protocolSelect = dialog.getByLabel("Stream protocol");
      await protocolSelect.selectOption("metro");
      assert.equal(
        await dialog.getByRole("button", { name: "Connect" }).isDisabled(),
        false,
      );
      await protocolSelect.selectOption("karabo_bridge");

      // Connect to mock pure-Node ZMTP Karabo Bridge REP server
      await endpointInput.fill(zmqMock.endpoint);
      const beforeDiscovery = (await native.invoke("state", {})).state
        .imagePath;
      await dialog.getByRole("button", { name: "Connect" }).click();
      const applySources = dialog.getByRole("button", { name: "Use sources" });
      const firstSource = dialog.getByLabel("Active stream source");
      await firstSource.waitFor();
      await dialog.getByRole("button", { name: "Cancel connection" }).click();
      await dialog.waitFor({ state: "hidden" });
      await streamTrigger.click();
      await dialog.getByRole("button", { name: "Connect" }).click();
      await firstSource.waitFor();
      assert.equal(
        (await native.invoke("state", {})).state.liveStream.awaitingSources,
        true,
      );
      assert.equal(await applySources.isDisabled(), true);
      await firstSource.selectOption("DET/A:xtdf::image.data");
      await dialog.getByText(/8 × 8/).waitFor();
      await page.waitForTimeout(500);
      const pending = (await native.invoke("state", {})).state;
      assert.ok(
        pending.liveStream.awaitingSources &&
          pending.liveStream.bufferCount > 0,
      );
      assert.equal(pending.imagePath, beforeDiscovery);
      assert.equal(await firstSource.inputValue(), "DET/A:xtdf::image.data");
      await applySources.click();
      await dialog.waitFor({ state: "hidden" });

      const strip = page.getByLabel("Live ZeroMQ stream status");
      await strip.waitFor({ state: "visible" });

      // Wait for Live badge and Train 900x + Stream location
      await page.waitForFunction(() => {
        const s = document.querySelector(
          '[aria-label="Live ZeroMQ stream status"]',
        );
        return (
          s &&
          s.textContent?.includes("Live") &&
          /Train 90\d\d/.test(s.textContent || "")
        );
      });
      assert.ok(
        await strip.locator(".live-stream-dot-live").isVisible(),
        `${name}: live green status dot should be rendered`,
      );
      const locationText = await page
        .getByLabel("Image location")
        .textContent();
      assert.match(locationText ?? "", /Stream:/);
      assert.match(locationText ?? "", /zmq:\/\/127\.0\.0\.1:/);
      assert.equal(
        await page.getByLabel("Integration previous image").isDisabled(),
        true,
        "local file arrows must be disabled during live stream",
      );

      // Switch live source in IntegrationImageSourceControl
      const sourceSelect = page.getByRole("combobox", { name: "Image source" });
      await sourceSelect.selectOption("DET/B:xtdf::image.data");
      await page.waitForFunction(() => {
        const el = document.querySelector('select[aria-label="Image source"]');
        return (
          el instanceof HTMLSelectElement &&
          el.value === "DET/B:xtdf::image.data"
        );
      });

      // Regression check: reopening Stream… dialog during active 5 Hz polling
      // must NOT wipe in-progress endpoint edits, and Active stream source shows & switches cleanly.
      await streamTrigger.click();
      await dialog.waitFor({ state: "visible" });
      const activeSourceSelect = dialog.getByLabel("Active stream source");
      assert.equal(
        await activeSourceSelect.inputValue(),
        "DET/B:xtdf::image.data",
        `${name}: Stream dialog must reflect current Active stream source`,
      );
      await activeSourceSelect.selectOption("DET/A:xtdf::image.data");
      await dialog.getByRole("button", { name: "Done" }).waitFor();
      await endpointInput.fill("tcp://edited-draft:7777");
      await page.waitForTimeout(700);
      assert.equal(
        await endpointInput.inputValue(),
        "tcp://edited-draft:7777",
        `${name}: polling must not overwrite open dialog draft`,
      );
      await dialog.getByRole("button", { name: "Reconnect" }).waitFor();
      await dialog.getByRole("button", { name: "Close" }).click();
      await dialog.waitFor({ state: "hidden" });
      await page.waitForFunction(() => {
        const el = document.querySelector('select[aria-label="Image source"]');
        return (
          el instanceof HTMLSelectElement &&
          el.value === "DET/A:xtdf::image.data"
        );
      });

      // Wait until live ring buffer reaches at least 3 trains, then Pause
      const readBufferCount = async () => {
        const text =
          (await strip
            .locator(".live-stream-metrics span")
            .last()
            .textContent()) ?? "";
        const m = text.match(/^Buffer (\d+)\/50/);
        return m ? Number(m[1]) : 0;
      };
      const readTrainId = async () => {
        const text =
          (await strip
            .locator(".live-stream-metrics span")
            .first()
            .textContent()) ?? "";
        const m = text.match(/Train (\d+)/);
        return m ? Number(m[1]) : 0;
      };
      await page.waitForFunction(() => {
        const text =
          document.querySelector(
            '[aria-label="Live ZeroMQ stream status"] .live-stream-metrics span:last-child',
          )?.textContent ?? "";
        const m = text.match(/^Buffer (\d+)\/50/);
        return Boolean(m && Number(m[1]) >= 3);
      });
      const pauseBtn = strip.getByRole("button", { name: "Pause" });
      await pauseBtn.click();
      await page.waitForFunction(
        () =>
          document
            .querySelector('[aria-label="Live ZeroMQ stream status"]')
            ?.textContent?.includes("Paused") ?? false,
      );
      const playBtn = strip.getByRole("button", { name: "Play", exact: true });
      await playBtn.waitFor();
      assert.equal(await pauseBtn.count(), 0);

      // Pause must hold the image while the receiver keeps buffering.
      await page.waitForTimeout(250);
      const pausedCount = await readBufferCount();
      const pausedTrainId = await readTrainId();
      assert.ok(
        pausedCount >= 3 && pausedCount <= 50,
        `${name}: unexpected pausedCount=${pausedCount}`,
      );
      // A full ring keeps receiving even when its displayed count stays at 50.
      const received = async () =>
        (await native.invoke("state", {})).state.liveStream.receivedCount;
      const before = await received();
      const deadline = Date.now() + 10000;
      while ((await received()) === before && Date.now() < deadline)
        await delay(100);
      assert.ok(
        (await received()) > before,
        "The paused receiver must continue receiving shots",
      );
      assert.equal(await readTrainId(), pausedTrainId);

      const prevFrameBtn = page.getByLabel("Integration previous frame");
      await prevFrameBtn.click();
      await page.waitForFunction((prevTid) => {
        const cur =
          document.querySelector(
            '[aria-label="Live ZeroMQ stream status"] .live-stream-metrics span:first-child',
          )?.textContent ?? "";
        const mCur = cur.match(/Train (\d+)/);
        return Boolean(mCur && Number(mCur[1]) < prevTid);
      }, pausedTrainId);

      // Resume following and confirm new trains arrive again
      await playBtn.click();
      await pauseBtn.waitFor();
      await page.waitForFunction(
        () =>
          document
            .querySelector('[aria-label="Live ZeroMQ stream status"]')
            ?.textContent?.includes("Live") ?? false,
      );
      try {
        await page.waitForFunction(
          ([minCount, minTid]) => {
            const countText =
              document.querySelector(
                '[aria-label="Live ZeroMQ stream status"] .live-stream-metrics span:last-child',
              )?.textContent ?? "";
            const trainText =
              document.querySelector(
                '[aria-label="Live ZeroMQ stream status"] .live-stream-metrics span:first-child',
              )?.textContent ?? "";
            const mc = countText.match(/^Buffer (\d+)\/50/);
            const mt = trainText.match(/Train (\d+)/);
            return Boolean(
              (mc && Number(mc[1]) > minCount) ||
              (mt && Number(mt[1]) > minTid),
            );
          },
          [pausedCount, pausedTrainId],
          { timeout: 5000 },
        );
      } catch (err) {
        const curStrip = await strip.textContent();
        throw new Error(
          `${name}: resume did not advance beyond pausedCount=${pausedCount}, pausedTrainId=${pausedTrainId} (strip="${curStrip}")`,
          { cause: err },
        );
      }

      // Regression check: live_stream_poll must pause automatically in Mask mode
      await button("Mask").click();
      await page.waitForTimeout(150);
      const countAtMaskEnter = pollCount;
      await page.waitForTimeout(700);
      assert.equal(
        pollCount,
        countAtMaskEnter,
        `${name}: live_stream_poll must not run outside Integration mode`,
      );
      await button("Integration").click();
      await tab("Image").click();

      // Stop stream (leaving buffered frames), verify Stream dialog source switching still works in buffered mode
      await strip.getByRole("button", { name: "Stop" }).click();
      await page.waitForFunction(
        () =>
          document
            .querySelector('[aria-label="Live ZeroMQ stream status"]')
            ?.textContent?.includes("Buffered") ?? false,
      );
      await streamTrigger.click();
      await dialog.waitFor({ state: "visible" });
      await dialog
        .getByLabel("Active stream source")
        .selectOption("DET/B:xtdf::image.data");
      await dialog.getByRole("button", { name: "Close" }).click();
      await dialog.waitFor({ state: "hidden" });
      await page.waitForFunction(() => {
        const el = document.querySelector('select[aria-label="Image source"]');
        return (
          el instanceof HTMLSelectElement &&
          el.value === "DET/B:xtdf::image.data"
        );
      });

      // Clear buffer in disconnected/buffered state discards buffered frames and hides strip
      await strip.getByRole("button", { name: "Clear" }).click();
      await strip.waitFor({ state: "hidden" });
      await assert.rejects(
        page.getByLabel("Integration previous frame").waitFor({ timeout: 250 }),
      );

      // Exercise two real configuration bindings with a mixed-ID Karabo packet.
      const shifted = await startMockZmtpRepServer(2);
      const independent = await startMockZmtpRepServer(2);
      const projectDir = await mkdtemp(
        join(tmpdir(), "dioptas-stream-project-"),
      );
      try {
        await native.invoke("configuration", { operation: "add" });
        await page.reload();
        await button("Integration").click();
        await tab("Image").click();
        await streamTrigger.click();
        await endpointInput.fill(shifted.endpoint);
        await dialog.getByRole("button", { name: "Connect" }).click();
        const mapping = dialog.locator(".live-stream-config-row select");
        await mapping.nth(1).waitFor();
        await mapping.first().selectOption("VAREX/B:xtdf::image.data");
        await mapping.nth(1).selectOption("DET/A:xtdf::image.data");
        await applySources.click();
        await dialog.waitFor({ state: "hidden" });
        await strip.getByText(/^Train [0-9]+$/).waitFor();
        await strip.getByRole("button", { name: "Pause" }).click();
        await streamTrigger.click();
        assert.equal(
          await mapping.first().inputValue(),
          "VAREX/B:xtdf::image.data",
        );
        assert.equal(
          await mapping.nth(1).inputValue(),
          "DET/A:xtdf::image.data",
        );
        const readings = dialog
          .locator(".live-stream-config-map span.live-stream-note")
          .filter({ hasText: /Train [0-9]+/ });
        await readings.nth(1).waitFor();
        const ids = (await readings.allTextContents()).map((text) =>
          Number(text.match(/Train ([0-9]+)/)?.[1]),
        );
        assert.equal(ids[0] - ids[1], 2);
        assert.ok(
          await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth + 2),
        );
        await dialog.getByRole("button", { name: "Close" }).click();
        const link = strip.getByRole("button", {
          name: "Link detector playback",
        });
        await link.waitFor();
        const linkedState = await native.invoke("state", {});
        assert.equal(linkedState.state.liveStream.paused, true);
        assert.ok(linkedState.state.liveStream.playbackView?.count > 0);
        assert.equal(await link.getAttribute("aria-pressed"), "true");
        await link.click();
        await strip
          .locator(
            '[aria-label="Link detector playback"][aria-pressed="false"]',
          )
          .waitFor();
        const path = join(projectDir, "preset.dio");
        assert.ok((await native.invoke("save_project", { path })).ok);
        await strip.getByRole("button", { name: "Stop" }).click();
        await strip.getByRole("button", { name: "Close" }).waitFor();
        const restored = await native.invoke("open_project", { path });
        assert.equal(restored.state.isLiveImage, false);
        assert.equal(restored.state.liveStream.connected, false);
        assert.equal(restored.state.liveStream.bufferCount, 0);
        assert.deepEqual(
          restored.state.liveStream.presetSources,
          linkedState.state.liveStream.configSources,
        );
        await page.reload();
        await button("Integration").click();
        await tab("Image").click();
        const saved = page.getByRole("group", { name: "Saved stream" });
        await saved.getByText(shifted.endpoint).waitFor();
        await streamTrigger.click();
        await dialog.getByText(/VAREX\/B:xtdf/).waitFor();
        await dialog.getByRole("button", { name: "Reconnect" }).waitFor();
        await dialog.getByRole("button", { name: "Cancel" }).click();
        assert.equal(
          (await native.invoke("state", {})).state.liveStream.connected,
          false,
        );
        await saved.getByRole("button", { name: "Reconnect" }).click();
        await strip.getByText(/^Train [0-9]+$/).waitFor();
        await link.waitFor();
        assert.equal(await link.getAttribute("aria-pressed"), "false");
        const resumed = await native.invoke("state", {});
        assert.deepEqual(
          resumed.state.liveStream.configSources,
          linkedState.state.liveStream.configSources,
        );
        assert.equal(resumed.state.isLiveImage, true);
        await strip.getByRole("button", { name: "Stop" }).click();
        await strip.getByRole("button", { name: "Close" }).waitFor();
        await native.invoke("open_project", { path });
        await page.reload();
        await button("Integration").click();
        await tab("Image").click();
        await saved.getByRole("button", { name: "Buffer only" }).click();
        await strip.getByText("Saved image").waitFor();
        const held = (await native.invoke("state", {})).state;
        assert.ok(held.liveStream.bufferCount > 0);
        assert.equal(held.isLiveImage, false);
        assert.equal(
          await strip.getByRole("button", { name: "Capture dark" }).count(),
          0,
        );
        assert.equal(held.imagePath, restored.state.imagePath);
        await streamTrigger.click();
        await dialog.getByLabel("Pulse reduction").selectOption("mean");
        await dialog.getByRole("button", { name: "Reconnect" }).click();
        await dialog.waitFor({ state: "hidden" });
        await page.waitForFunction(async () => {
          const { state } = await window.__liveInvoke("state", {});
          return (
            state.liveStream.pulseMode === "mean" &&
            state.liveStream.bufferCount > 0
          );
        });
        await page.waitForTimeout(700);
        const changed = (await native.invoke("state", {})).state;
        assert.equal(changed.liveStream.paused, true);
        assert.equal(changed.liveStream.playbackLinked, false);
        assert.equal(changed.isLiveImage, false);
        assert.equal(changed.imagePath, held.imagePath);
        await strip.getByText(/^Latest train /).waitFor();
        await strip.getByText(/^Received /).waitFor();
        await strip.getByRole("button", { name: "Stop" }).click();
        await strip.getByRole("button", { name: "View buffered" }).click();
        await strip.getByText(/^Train [0-9]+$/).waitFor();
        const offline = (await native.invoke("state", {})).state;
        assert.equal(offline.liveStream.connected, false);
        assert.equal(offline.isLiveImage, true);
        await native.invoke("open_project", { path });
        await page.reload();
        await button("Integration").click();
        await tab("Image").click();
        await saved.getByRole("button", { name: "Buffer only" }).click();
        await strip.getByText("Saved image").waitFor();
        await strip.getByRole("button", { name: "Live", exact: true }).click();
        await strip.getByText(/^Train [0-9]+$/).waitFor();
        assert.equal(
          (await native.invoke("state", {})).state.isLiveImage,
          true,
        );
        await link.click();
        await strip.getByRole("button", { name: "Both live" }).click();
        await page.waitForFunction(async () => {
          const { state } = await window.__liveInvoke("state", {});
          return (
            state.liveStream.playbackView?.index > 0 &&
            state.combination.configurations.every((c) => c.liveTrainId != null)
          );
        });
        await strip.getByRole("button", { name: "Stop" }).click();
        await strip.getByRole("button", { name: "Clear" }).click();
        await strip.waitFor({ state: "hidden" });

        // A file and an independently mapped stream can coexist. Only explicit
        // consent enables combined products for this particular file frame.
        const file = join(projectDir, "reference.npy");
        await writeTestImage(file);
        const calibration = join(projectDir, "reference.poni");
        await writeFile(
          calibration,
          [
            "poni_version: 2.1",
            "Detector: Detector",
            'Detector_config: {"pixel1":0.0001,"pixel2":0.0001,"max_shape":[8,8],"orientation":3}',
            "Distance: 0.1",
            "Poni1: 0.0004",
            "Poni2: 0.0004",
            "Rot1: 0",
            "Rot2: 0",
            "Rot3: 0",
            "Wavelength: 3e-11",
            "",
          ].join("\n"),
        );
        for (const index of [1, 0]) {
          for (const [action, args] of [
            ["configuration", { operation: "select", index }],
            ["open_image", { path: file }],
            ["open_calibration", { path: calibration }],
          ]) {
            const result = await native.invoke(action, args);
            assert.ok(result.ok, result.error);
          }
        }
        await page.evaluate(() =>
          localStorage.setItem("dioptas-layout:configuration-controls", "true"),
        );
        await page.reload();
        await button("Integration").click();
        await tab("Image").click();
        const optionsBtn = page.getByRole("button", {
          name: "Combination settings",
        });
        const optionsDialog = page.getByRole("dialog", {
          name: "Combination settings",
        });
        await optionsBtn.click();
        const group = page.getByRole("combobox", { name: "Combine group" });
        await group.waitFor();
        assert.equal(await group.inputValue(), "1");
        await page.keyboard.press("Escape");
        await optionsDialog.waitFor({ state: "hidden" });
        assert.equal(
          await optionsBtn.evaluate((el) => document.activeElement === el),
          true,
        );
        await streamTrigger.click();
        await endpointInput.fill(independent.endpoint);
        await dialog
          .getByRole("button", { name: "Connect", exact: true })
          .click();
        await mapping.nth(1).waitFor();
        await mapping.first().selectOption("");
        await mapping.nth(1).selectOption("VAREX/B:xtdf::image.data");
        await applySources.click();
        await dialog.waitFor({ state: "hidden" });
        await strip.getByText(/Varex · Live in background/).waitFor();
        assert.equal(await strip.getByRole("button").count(), 0);
        const allow = button("Allow fixed reference");
        await allow.waitFor();
        const mixed = (await native.invoke("state", {})).state;
        assert.equal(mixed.imagePath, file);
        assert.equal(mixed.combination.ready, false);
        assert.ok(mixed.combination.configurations[1].liveTrainId);
        await allow.click();
        await page
          .locator(".configuration-combination button[aria-pressed=true]")
          .filter({ hasText: "Fixed reference" })
          .waitFor();
        assert.equal(
          (await native.invoke("state", {})).state.combination.ready,
          true,
        );
        await optionsBtn.click();
        await group.waitFor();
        await group.selectOption("");
        await page.getByText("Standalone detector", { exact: true }).waitFor();
        await group.selectOption("1");
        await page.keyboard.press("Escape");
        await optionsDialog.waitFor({ state: "hidden" });
        assert.equal(
          await optionsBtn.evaluate((el) => document.activeElement === el),
          true,
        );
        await allow.waitFor();
        assert.equal(
          (await native.invoke("state", {})).state.combination.ready,
          false,
        );
      } finally {
        await rm(projectDir, { recursive: true, force: true });
        await shifted.close();
        await independent.close();
      }

      assert.deepEqual(errors, [], `${name}: uncaught page errors: ${errors}`);
      console.log(`${name}: live_stream_smoke passed`);
    } finally {
      await browser.close();
      await native.close();
      await zmqMock.close();
    }
  }
} finally {
  await server.close();
}
