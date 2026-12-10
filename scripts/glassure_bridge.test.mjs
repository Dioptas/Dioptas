import assert from "node:assert/strict";
import { test } from "node:test";
import {
  BATCH_GLASSURE_CHUNK_SIZE,
  DESKTOP_MAX_URL_LENGTH,
  DESKTOP_URL_LIMIT_NOTICE,
  DesktopUrlLimitError,
  GLASSURE_BRIDGE_CHANNEL,
  GLASSURE_BRIDGE_VERSION,
  GLASSURE_HOSTED_URL,
  GLASSURE_SETTINGS_KEY,
  GlassureBridgeClient,
  MAX_BATCH_TOTAL_FRAMES,
  adaptiveBatchChunkSize,
  buildCompactHashPayload,
  canSendPatternToGlassure,
  encodeCompactHashImportUrl,
  hasActiveGlassureBackground,
  normalizeGlassureUrl,
  resolveBootstrapGlassureUrl,
  writeGlassureSettings,
} from "../src/glassureBridge.ts";

function createMemoryStorage() {
  const map = new Map();
  return {
    getItem(k) {
      return map.has(k) ? map.get(k) : null;
    },
    setItem(k, v) {
      map.set(k, String(v));
    },
  };
}

function createHarness(overrides = {}) {
  const storage = overrides.storage ?? createMemoryStorage();
  const postedBroadcast = [];
  const openCalls = [];
  const postedCrossOrigin = [];
  let bcChannel = null;
  let broadcastCreatedCount = 0;
  let msgListener = null;
  let seq = 0;

  const client = new GlassureBridgeClient({
    isTauri: overrides.isTauri ?? (() => false),
    locationHref:
      overrides.locationHref ??
      (() => "https://hub.example/user/alice/dioptas/"),
    healthUrl:
      overrides.healthUrl ??
      (() => "https://hub.example/user/alice/glassure/api/health"),
    glassureAutoUrl:
      overrides.glassureAutoUrl ??
      (() => "https://hub.example/user/alice/glassure/"),
    bootstrapGlassureUrl: overrides.bootstrapGlassureUrl,
    fetch:
      overrides.fetch ??
      (async () => ({
        ok: false,
        json: async () => {
          throw new Error("not found");
        },
      })),
    openWindow:
      overrides.openWindow ??
      ((url, target) => {
        const win = {
          closed: false,
          url,
          target,
          postMessage(msg, targetOrigin) {
            postedCrossOrigin.push({ msg, targetOrigin, win });
          },
        };
        openCalls.push(win);
        return win;
      }),
    createBroadcastChannel: () => {
      broadcastCreatedCount += 1;
      bcChannel = {
        onmessage: null,
        postMessage(msg) {
          postedBroadcast.push(msg);
        },
        close() {},
      };
      return bcChannel;
    },
    addWindowMessageListener: (listener) => {
      msgListener = listener;
      return () => {
        msgListener = null;
      };
    },
    storage,
    randomUUID: () => `req-${++seq}`,
    sameOriginAckTimeoutMs: overrides.sameOriginAckTimeoutMs ?? 120,
    sameOriginReadyTimeoutMs: overrides.sameOriginReadyTimeoutMs ?? 300,
    crossOriginReadyTimeoutMs: overrides.crossOriginReadyTimeoutMs ?? 300,
    crossOriginAckTimeoutMs: overrides.crossOriginAckTimeoutMs ?? 120,
    crossOriginPingIntervalMs: overrides.crossOriginPingIntervalMs ?? 25,
  });

  return {
    client,
    storage,
    postedBroadcast,
    openCalls,
    postedCrossOrigin,
    getBroadcastCreatedCount: () => broadcastCreatedCount,
    emitBroadcast(data) {
      bcChannel?.onmessage?.({ data });
    },
    emitWindowMessage({ origin, data, source }) {
      msgListener?.({ origin, data, source });
    },
  };
}

const sampleResult = (overrides = {}) => ({
  sample: {
    q: [1.0, 2.0, 3.0],
    intensity: [100.25, 200.5, 150.75],
  },
  unsubtractedSample: {
    q: [1.0, 2.0, 3.0],
    intensity: [130.25, 240.5, 180.75],
  },
  background: {
    q: [1.0, 2.0, 3.0],
    intensity: [20.0, 25.0, 20.0],
  },
  backgroundKind: "image2d",
  backgroundName: "empty_cap.npy",
  backgroundScale: 1.5,
  hasMultipleBackgrounds: false,
  name: "ceo2_00002",
  sourcePath: "/data/ceo2.h5",
  frameIndex: 2,
  wavelengthAngstrom: 0.4133,
  ...overrides,
});

function packF64Frames(rows) {
  const stride = rows[0].length;
  const total = rows.length * stride;
  const bytes = new Uint8Array(total * 8);
  const view = new DataView(bytes.buffer);
  for (let r = 0; r < rows.length; r++) {
    for (let c = 0; c < stride; c++) {
      view.setFloat64((r * stride + c) * 8, rows[r][c], true);
    }
  }
  return { bufferData: bytes, count: total, stride };
}

test("normalizeGlassureUrl enforces strict RFC 3986 URI bytes, ports, and allowed origins", () => {
  assert.equal(
    normalizeGlassureUrl("https://glassure.vercel.app/bridge")?.href,
    GLASSURE_HOSTED_URL,
  );
  assert.equal(
    normalizeGlassureUrl("https://glassure.vercel.app:8443/app?q=1%202#payload")
      ?.href,
    "https://glassure.vercel.app:8443/app?q=1%202#payload",
  );
  assert.equal(
    normalizeGlassureUrl("http://localhost:5173/app")?.href,
    "http://localhost:5173/app",
  );
  assert.equal(
    normalizeGlassureUrl("http://127.0.0.1:4173/")?.href,
    "http://127.0.0.1:4173/",
  );
  for (const bad of [
    "",
    "javascript:alert(1)",
    "http://example.com/",
    "https://127.0.0.1/",
    "https://glassure.local/",
    "https://glassure.vercel.app./",
    "https://user:pass@glassure.vercel.app/",
    "http://localhost@evil.com/",
    'https://glassure.vercel.app/#"bad"',
    "https://glassure.vercel.app/ white",
    "https://glassure.vercel.app/#$(id)",
    "https://glassure.vercel.app/#$var",
    "https://glassure.vercel.app/#%ZZ",
    "https://glassure.vercel.app/#%2",
    "https://glassure.vercel.app/#%",
    "http://localhost:0/",
    "http://localhost:0000/",
    "http://localhost:080/",
    "http://localhost:+5173/",
    "http://localhost:99999/",
    "http://localhost:/",
  ]) {
    assert.equal(normalizeGlassureUrl(bad), null, bad);
  }
});

test("same-origin discovery validates JupyterLab health JSON and tracks BroadcastChannel tabs", async () => {
  // SPA fallback HTML (non-JSON) keeps glassure unavailable
  const htmlHarness = createHarness({
    fetch: async () => ({
      ok: true,
      json: async () => {
        throw new SyntaxError("Unexpected token '<'");
      },
    }),
  });
  assert.equal(await htmlHarness.client.probeJupyterHealth(), false);
  assert.equal(htmlHarness.client.getSnapshot().available, false);
  assert.equal(htmlHarness.postedBroadcast[0].type, "dioptas:ping");
  assert.equal(htmlHarness.postedBroadcast[0].channel, GLASSURE_BRIDGE_CHANNEL);
  assert.equal(htmlHarness.postedBroadcast[0].version, GLASSURE_BRIDGE_VERSION);
  htmlHarness.client.dispose();

  // Valid JupyterLab health endpoint enables same-origin transport
  const jup = createHarness({
    fetch: async () => ({
      ok: true,
      json: async () => ({ ok: true, app: "glassure" }),
    }),
  });
  assert.equal(await jup.client.probeJupyterHealth(), true);
  let snap = jup.client.getSnapshot();
  assert.equal(snap.available, true);
  assert.equal(snap.transport, "same-origin");
  assert.equal(snap.targetUrl, "https://hub.example/user/alice/glassure/");

  let disconnected = 0;
  jup.client.onDisconnect(() => {
    disconnected += 1;
  });
  jup.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ready",
    instanceId: "tab-1",
    mode: "jupyter",
  });
  assert.equal(jup.client.getSnapshot().liveCount, 1);

  jup.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:closing",
    instanceId: "tab-1",
  });
  snap = jup.client.getSnapshot();
  assert.equal(snap.liveCount, 0);
  assert.equal(disconnected, 1);
  jup.client.dispose();
});

test("same-origin opens tab synchronously before awaiting ready, fetches fresh patterns post-ready, separates sample/raw-sample IDs, and handles ACK timeout", async () => {
  const h = createHarness({
    fetch: async () => ({
      ok: true,
      json: async () => ({ ok: true, app: "glassure" }),
    }),
    sameOriginAckTimeoutMs: 60,
  });
  await h.client.probeJupyterHealth();

  let releaseRpc;
  const rpcStarted = [];
  const pendingPromise = h.client.sendPattern({
    action: "sample",
    fetchPatterns: async (includeBg) => {
      rpcStarted.push(includeBg);
      return new Promise((resolve) => {
        releaseRpc = resolve;
      });
    },
  });

  // window.open MUST fire synchronously; fetchPatterns waits until Glassure becomes ready!
  assert.equal(h.openCalls.length, 1);
  assert.equal(h.openCalls[0].url, "https://hub.example/user/alice/glassure/");
  assert.equal(h.openCalls[0].target, "glassure-app");
  assert.deepEqual(rpcStarted, []);

  // Glassure announces ready -> now fetchPatterns starts and gets the freshest pattern.
  h.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ready",
    instanceId: "tab-live",
    mode: "jupyter",
  });
  await new Promise((r) => setTimeout(r, 5));
  assert.deepEqual(rpcStarted, [false]);
  releaseRpc(sampleResult());

  await new Promise((r) => setTimeout(r, 5));
  const msg = h.postedBroadcast.find((m) => m.type === "dioptas:load-pattern");
  assert.ok(msg);
  assert.equal(msg.mode, "upsert");
  assert.equal(msg.pattern.id, "dioptas:sample:/data/ceo2.h5#2");
  assert.equal(msg.pattern.role, "sample");
  assert.ok(msg.pattern.q instanceof Float64Array);
  assert.ok(msg.pattern.intensity instanceof Float64Array);
  assert.deepEqual([...msg.pattern.intensity], [100.25, 200.5, 150.75]);
  assert.equal(msg.pattern.metadata.subtractedInDioptas, true);

  h.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ack",
    requestId: msg.requestId,
    ok: true,
  });
  const res = await pendingPromise;
  assert.equal(res.ok, true);

  // Sample + Background MUST use distinct `dioptas:raw-sample:` ID so it never overwrites `dioptas:sample:`
  const res2Promise = h.client.sendPattern({
    action: "sample-and-background",
    fetchPatterns: async (includeBg) => {
      assert.equal(includeBg, true);
      return sampleResult({ hasMultipleBackgrounds: true });
    },
  });
  assert.equal(h.openCalls.length, 1);
  await new Promise((r) => setTimeout(r, 5));
  const msg2 = h.postedBroadcast.at(-1);
  assert.equal(msg2.type, "dioptas:load-pattern");
  assert.equal(msg2.pattern.id, "dioptas:raw-sample:/data/ceo2.h5#2");
  assert.notEqual(msg2.pattern.id, msg.pattern.id);
  assert.equal(msg2.pattern.metadata.subtractedInDioptas, false);
  assert.deepEqual([...msg2.pattern.intensity], [130.25, 240.5, 180.75]);
  assert.equal(msg2.background.id, "dioptas:bkg:empty_cap.npy");
  assert.equal(msg2.background.role, "background");
  assert.deepEqual([...msg2.background.intensity], [20.0, 25.0, 20.0]);
  h.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ack",
    requestId: msg2.requestId,
    ok: true,
  });
  const res2 = await res2Promise;
  assert.equal(res2.ok, true);
  assert.match(res2.notice, /multiple Dioptas backgrounds active/);

  // Zombie tab silent close -> ack timeout clears liveTabs and emits ping
  const zombieRes = await h.client.sendPattern({
    action: "sample",
    fetchPatterns: async () => sampleResult(),
  });
  assert.equal(zombieRes.ok, false);
  assert.match(zombieRes.error, /did not acknowledge/i);
  assert.equal(h.client.getSnapshot().liveCount, 0);
  h.client.dispose();
});

test("cross-origin skips BroadcastChannel, validates origin+source strictly, emits periodic ping, and resets state on ACK timeout", async () => {
  const storage = createMemoryStorage();
  writeGlassureSettings(storage, {
    mode: "web",
    customUrl: "",
    includeBackgroundInSync: false,
  });
  const h = createHarness({
    storage,
    crossOriginAckTimeoutMs: 50,
    crossOriginPingIntervalMs: 15,
  });
  assert.equal(h.getBroadcastCreatedCount(), 0);
  const snap = h.client.getSnapshot();
  assert.equal(snap.available, true);
  assert.equal(snap.transport, "cross-origin");

  let disconnects = 0;
  h.client.onDisconnect(() => {
    disconnects += 1;
  });

  const p1 = h.client.sendPattern({
    action: "background",
    fetchPatterns: async () => sampleResult(),
  });
  assert.equal(h.openCalls.length, 1);
  assert.equal(
    h.openCalls[0].url,
    "https://glassure.vercel.app/bridge?bridge=1",
  );
  const win = h.openCalls[0];

  // Wait for periodic cross-origin dioptas:ping to fire before ready
  await new Promise((r) => setTimeout(r, 35));
  assert.ok(
    h.postedCrossOrigin.some(
      (entry) =>
        entry.msg.type === "dioptas:ping" &&
        entry.targetOrigin === "https://glassure.vercel.app",
    ),
  );

  // Spoofed origin or null source MUST be ignored
  h.emitWindowMessage({
    origin: "https://evil.example",
    source: win,
    data: {
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ready",
      instanceId: "evil",
      mode: "web",
    },
  });
  h.emitWindowMessage({
    origin: "https://glassure.vercel.app",
    source: null,
    data: {
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ready",
      instanceId: "null-src",
      mode: "web",
    },
  });
  assert.equal(
    h.postedCrossOrigin.some((e) => e.msg.type === "dioptas:load-pattern"),
    false,
  );

  // Real origin + matching WindowProxy triggers load-pattern
  h.emitWindowMessage({
    origin: "https://glassure.vercel.app",
    source: win,
    data: {
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ready",
      instanceId: "web-1",
      mode: "web",
    },
  });
  await new Promise((r) => setTimeout(r, 10));
  const loadMsgs = h.postedCrossOrigin.filter(
    (e) => e.msg.type === "dioptas:load-pattern",
  );
  assert.equal(loadMsgs.length, 1);
  assert.equal(loadMsgs[0].targetOrigin, "https://glassure.vercel.app");
  assert.equal(loadMsgs[0].msg.pattern.role, "background");
  assert.equal(loadMsgs[0].msg.pattern.id, "dioptas:bkg:/data/ceo2.h5#2");

  // Rogue ack ignored, matching origin+source ack resolves
  h.emitWindowMessage({
    origin: "https://evil.example",
    source: win,
    data: {
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ack",
      requestId: loadMsgs[0].msg.requestId,
      ok: true,
    },
  });
  h.emitWindowMessage({
    origin: "https://glassure.vercel.app",
    source: win,
    data: {
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ack",
      requestId: loadMsgs[0].msg.requestId,
      ok: true,
    },
  });
  assert.equal((await p1).ok, true);
  assert.equal(h.client.getSnapshot().crossOriginReady, true);

  // Cross-origin ACK timeout while popup is still open clears crossOriginReady & fires disconnect,
  // but PRESERVES crossOriginWindow so the next click re-handshakes via ping without reloading Glassure!
  const timedOut = await h.client.sendPattern({
    action: "sample",
    fetchPatterns: async () => sampleResult(),
  });
  assert.equal(timedOut.ok, false);
  assert.match(timedOut.error, /did not acknowledge/i);
  assert.equal(h.client.getSnapshot().crossOriginReady, false);
  assert.equal(h.client.isLiveConnected(), false);
  assert.equal(disconnects, 1);

  const pReuse = h.client.sendPattern({
    action: "sample",
    fetchPatterns: async () => sampleResult(),
  });
  assert.equal(h.openCalls.length, 1);
  h.emitWindowMessage({
    origin: "https://glassure.vercel.app",
    source: win,
    data: {
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ready",
      instanceId: "web-1",
      mode: "web",
    },
  });
  await new Promise((r) => setTimeout(r, 10));
  const reusedLoad = h.postedCrossOrigin
    .filter((e) => e.msg.type === "dioptas:load-pattern")
    .at(-1);
  h.emitWindowMessage({
    origin: "https://glassure.vercel.app",
    source: win,
    data: {
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ack",
      requestId: reusedLoad.msg.requestId,
      ok: true,
    },
  });
  assert.equal((await pReuse).ok, true);

  // When the popup IS closed, a subsequent send opens a fresh ?bridge=1 popup
  win.closed = true;
  const p3 = h.client.sendPattern({
    action: "sample",
    fetchPatterns: async () => sampleResult(),
  });
  assert.equal(h.openCalls.length, 2);
  const win2 = h.openCalls[1];
  h.emitWindowMessage({
    origin: "https://glassure.vercel.app",
    source: win2,
    data: {
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ready",
      instanceId: "web-2",
      mode: "web",
    },
  });
  await new Promise((r) => setTimeout(r, 10));
  const lastLoad = h.postedCrossOrigin
    .filter((e) => e.msg.type === "dioptas:load-pattern")
    .at(-1);
  h.emitWindowMessage({
    origin: "https://glassure.vercel.app",
    source: win2,
    data: {
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ack",
      requestId: lastLoad.msg.requestId,
      ok: true,
    },
  });
  assert.equal((await p3).ok, true);
  h.client.dispose();
});

test("sendBatch decodes f64le buffers, scopes exportName+index IDs, adapts large-bin chunking, and guards mismatches", async () => {
  assert.equal(adaptiveBatchChunkSize(2000), BATCH_GLASSURE_CHUNK_SIZE);
  assert.equal(adaptiveBatchChunkSize(100_000), 41);

  const storage = createMemoryStorage();
  writeGlassureSettings(storage, {
    mode: "custom",
    customUrl: "https://hub.example/user/alice/glassure/",
    includeBackgroundInSync: false,
  });
  const h = createHarness({
    storage,
    locationHref: () => "https://hub.example/user/alice/dioptas/",
  });
  h.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ready",
    instanceId: "batch-tab",
    mode: "jupyter",
  });

  const totalFrames = BATCH_GLASSURE_CHUNK_SIZE + 2;
  const rows = Array.from({ length: totalFrames }, (_, idx) => [
    idx + 0.12345678901234,
    idx * 2 + 0.98765432109876,
  ]);
  const progressEvents = [];
  const batchPromise = h.client.sendBatch({
    onProgress: (sent, total) => progressEvents.push([sent, total]),
    fetchChunk: async (startIndex, count) => {
      const end = Math.min(totalFrames, startIndex + count);
      const sliceRows = rows.slice(startIndex, end);
      const {
        bufferData,
        count: sampleCount,
        stride,
      } = packF64Frames(sliceRows);
      return {
        q: [1.5, 3.0],
        frames: sliceRows.map((_, i) => ({
          index: startIndex + i,
          name: `scan_${String(startIndex + i).padStart(5, "0")}`,
          sourcePath: "/data/ramp.h5",
          frameIndex: startIndex + i,
          intensity: {
            bufferId: `buf-${startIndex}`,
            dtype: "f64le",
            count: sampleCount,
            offset: i * stride,
            length: stride,
            data: bufferData,
          },
        })),
        startIndex,
        totalFrames,
        hasMore: end < totalFrames,
        wavelengthAngstrom: 0.4,
        batchBackgroundApplied: true,
        normalized: false,
        exportName: "run_42",
      };
    },
  });

  for (let c = 0; c < 2; c++) {
    await new Promise((r) => setTimeout(r, 10));
    const chunkMsg = h.postedBroadcast
      .filter((m) => m.type === "dioptas:load-batch")
      .at(c);
    assert.ok(chunkMsg, `missing chunk ${c}`);
    assert.equal(chunkMsg.chunkIndex, c);
    assert.equal(chunkMsg.totalChunks, 2);
    h.emitBroadcast({
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ack",
      requestId: chunkMsg.requestId,
      ok: true,
    });
  }

  const batchRes = await batchPromise;
  assert.equal(batchRes.ok, true);
  assert.equal(batchRes.sentFrames, totalFrames);
  assert.deepEqual(progressEvents, [
    [BATCH_GLASSURE_CHUNK_SIZE, totalFrames],
    [totalFrames, totalFrames],
  ]);
  const sentChunks = h.postedBroadcast.filter(
    (m) => m.type === "dioptas:load-batch",
  );
  assert.equal(sentChunks[0].batchId, sentChunks[1].batchId);
  assert.equal(sentChunks[1].patterns.length, 2);
  const lastFrame = sentChunks[1].patterns[1];
  assert.equal(
    lastFrame.id,
    `dioptas:batch:run_42:/data/ramp.h5#${totalFrames - 1}`,
  );
  assert.ok(lastFrame.intensity instanceof Float64Array);
  assert.deepEqual([...lastFrame.intensity], rows[totalFrames - 1]);

  // Verify large binCount uses adaptive chunk size & mid-transfer q.length mismatch fails cleanly
  const requestedCounts = [];
  const mismatchPromise = h.client.sendBatch({
    binCount: 100_000,
    fetchChunk: async (startIndex, count) => {
      requestedCounts.push(count);
      const bigQ = Array.from(
        { length: startIndex === 0 ? 100_000 : 10 },
        (_, k) => k + 1,
      );
      const frame = {
        index: startIndex,
        name: "f",
        sourcePath: null,
        frameIndex: null,
        intensity: {
          bufferId: `b-${startIndex}`,
          dtype: "f64le",
          count: bigQ.length,
          offset: 0,
          length: bigQ.length,
          data: new Uint8Array(bigQ.length * 8),
        },
      };
      return {
        q: bigQ,
        frames: [frame],
        startIndex,
        totalFrames: 50,
        hasMore: startIndex === 0,
        wavelengthAngstrom: 0.4,
        batchBackgroundApplied: false,
        normalized: false,
      };
    },
  });
  await new Promise((r) => setTimeout(r, 10));
  const largeFirst = h.postedBroadcast
    .filter((m) => m.type === "dioptas:load-batch")
    .at(-1);
  h.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ack",
    requestId: largeFirst.requestId,
    ok: true,
  });
  const mismatchRes = await mismatchPromise;
  assert.deepEqual(requestedCounts, [41, 41]);
  assert.equal(mismatchRes.ok, false);
  assert.match(mismatchRes.error, /changed while sending/i);

  // Reject totalFrames > MAX_BATCH_TOTAL_FRAMES (4096) upfront without sending any chunk
  const sentBeforeCap = h.postedBroadcast.length;
  const overLimit = await h.client.sendBatch({
    fetchChunk: async () => ({
      q: [1.0, 2.0],
      frames: [
        {
          index: 0,
          name: "f0",
          sourcePath: null,
          frameIndex: 0,
          intensity: {
            bufferId: "over",
            dtype: "f64le",
            count: 2,
            offset: 0,
            length: 2,
            data: new Uint8Array(16),
          },
        },
      ],
      startIndex: 0,
      totalFrames: MAX_BATCH_TOTAL_FRAMES + 1,
      hasMore: true,
      wavelengthAngstrom: 0.4,
      batchBackgroundApplied: false,
      normalized: false,
    }),
  });
  assert.equal(overLimit.ok, false);
  assert.match(overLimit.error, /4096/);
  assert.equal(h.postedBroadcast.length, sentBeforeCap);

  // Monotonic totalChunks: totalChunks never decreases across uneven server chunk sizes
  const monoChunks = [];
  let monoCall = 0;
  const monoPromise = h.client.sendBatch({
    fetchChunk: async (startIndex) => {
      monoCall += 1;
      const len = monoCall <= 2 ? 1 : 3;
      const chunkRows = Array.from({ length: len }, (_, i) => [
        startIndex + i,
        1.0,
      ]);
      const {
        bufferData,
        count: sampleCount,
        stride,
      } = packF64Frames(chunkRows);
      return {
        q: [1.0, 2.0],
        frames: chunkRows.map((_, i) => ({
          index: startIndex + i,
          name: `m${startIndex + i}`,
          sourcePath: null,
          frameIndex: startIndex + i,
          intensity: {
            bufferId: `mono-${monoCall}`,
            dtype: "f64le",
            count: sampleCount,
            offset: i * stride,
            length: stride,
            data: bufferData,
          },
        })),
        startIndex,
        totalFrames: 5,
        hasMore: startIndex + len < 5,
        wavelengthAngstrom: 0.4,
        batchBackgroundApplied: false,
        normalized: false,
      };
    },
  });
  for (let c = 0; c < 3; c++) {
    await new Promise((r) => setTimeout(r, 10));
    const latestBatch = h.postedBroadcast
      .filter((m) => m.type === "dioptas:load-batch")
      .at(-1);
    monoChunks.push(latestBatch.totalChunks);
    h.emitBroadcast({
      channel: GLASSURE_BRIDGE_CHANNEL,
      version: GLASSURE_BRIDGE_VERSION,
      type: "glassure:ack",
      requestId: latestBatch.requestId,
      ok: true,
    });
  }
  assert.equal((await monoPromise).ok, true);
  assert.deepEqual(monoChunks, [2, 3, 3]);
  h.client.dispose();
});

test("Tauri Desktop keeps Glassure disabled; encodeCompactHashImportUrl stays verified <= 2048 chars", async () => {
  const storage = createMemoryStorage();
  writeGlassureSettings(storage, {
    mode: "web",
    customUrl: "",
    includeBackgroundInSync: false,
  });
  const h = createHarness({
    isTauri: () => true,
    locationHref: () => "tauri://localhost",
    storage,
  });

  const snap = h.client.getSnapshot();
  assert.equal(snap.available, false);
  assert.equal(snap.transport, null);
  assert.equal(h.getBroadcastCreatedCount(), 0);
  const deskPattern = await h.client.sendPattern({
    action: "sample",
    fetchPatterns: async () => sampleResult(),
  });
  assert.equal(deskPattern.ok, false);
  assert.match(deskPattern.error, /Web and JupyterLab/i);
  h.client.dispose();

  // Standalone compact hash encoder check
  const sample = sampleResult();
  const href = await encodeCompactHashImportUrl(
    GLASSURE_HOSTED_URL,
    buildCompactHashPayload("upsert", {
      id: "dioptas:sample:/data/ceo2.h5#2",
      name: sample.name,
      q: sample.sample.q,
      intensity: sample.sample.intensity,
      role: "sample",
      metadata: { wavelengthAngstrom: sample.wavelengthAngstrom },
    }),
  );
  assert.ok(href.length <= DESKTOP_MAX_URL_LENGTH);
  const launched = new URL(href);
  assert.ok(launched.hash.startsWith("#import="));
  const b64 = launched.hash
    .slice("#import=".length)
    .replaceAll("-", "+")
    .replaceAll("_", "/");
  const compressed = Buffer.from(b64, "base64");
  const stream = new Blob([compressed])
    .stream()
    .pipeThrough(new DecompressionStream("gzip"));
  const decodedJson = JSON.parse(await new Response(stream).text());
  assert.equal(decodedJson.v, 1);
  assert.equal(decodedJson.p.wl, 0.4133);

  const bigQ = Array.from({ length: 1200 }, (_, i) => i * 0.017123456789 + 0.5);
  const bigY = Array.from(
    { length: 1200 },
    (_, i) => Math.sin(i * 1.37) * 9999.123456789,
  );
  await assert.rejects(
    () =>
      encodeCompactHashImportUrl(
        GLASSURE_HOSTED_URL,
        buildCompactHashPayload("upsert", {
          id: "big",
          name: "big",
          q: bigQ,
          intensity: bigY,
          role: "sample",
        }),
      ),
    (err) =>
      err instanceof DesktopUrlLimitError &&
      err.message === DESKTOP_URL_LIMIT_NOTICE,
  );
});

test("live auto-sync emits clearBackground when background inclusion is disabled and pauses on disconnect", async () => {
  const storage = createMemoryStorage();
  writeGlassureSettings(storage, {
    mode: "custom",
    customUrl: "https://hub.example/user/alice/glassure/",
    includeBackgroundInSync: true,
  });
  const h = createHarness({
    storage,
    locationHref: () => "https://hub.example/user/alice/dioptas/",
    sameOriginAckTimeoutMs: 50,
  });
  assert.equal(h.client.prepareLiveTabOnUserClick().ok, true);
  h.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ready",
    instanceId: "live-1",
    mode: "jupyter",
  });

  // With includeBackgroundInSync=true -> sends unsubtracted sample + background + no clearBackground
  const liveWithBgPromise = h.client.sendPattern({
    action: "live",
    fetchPatterns: async (includeBg) => {
      assert.equal(includeBg, true);
      return sampleResult();
    },
  });
  await new Promise((r) => setTimeout(r, 5));
  const liveWithBg = h.postedBroadcast
    .filter((m) => m.type === "dioptas:load-pattern")
    .at(-1);
  assert.equal(liveWithBg.mode, "live");
  assert.equal(liveWithBg.pattern.id, "dioptas-live");
  assert.equal(liveWithBg.pattern.metadata.subtractedInDioptas, false);
  assert.equal(liveWithBg.background.id, "dioptas-live-bkg");
  assert.equal(liveWithBg.clearBackground, undefined);
  h.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ack",
    requestId: liveWithBg.requestId,
    ok: true,
  });
  assert.equal((await liveWithBgPromise).ok, true);

  // Toggle includeBackgroundInSync=false -> sends subtracted sample + clearBackground=true + no background
  h.client.updateSettings({ includeBackgroundInSync: false });
  const liveNoBgPromise = h.client.sendPattern({
    action: "live",
    fetchPatterns: async (includeBg) => {
      assert.equal(includeBg, false);
      return sampleResult();
    },
  });
  await new Promise((r) => setTimeout(r, 5));
  const liveNoBg = h.postedBroadcast
    .filter((m) => m.type === "dioptas:load-pattern")
    .at(-1);
  assert.equal(liveNoBg.mode, "live");
  assert.equal(liveNoBg.pattern.id, "dioptas-live");
  assert.equal(liveNoBg.pattern.metadata.subtractedInDioptas, true);
  assert.equal(liveNoBg.background, undefined);
  assert.equal(liveNoBg.clearBackground, true);
  h.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ack",
    requestId: liveNoBg.requestId,
    ok: true,
  });
  assert.equal((await liveNoBgPromise).ok, true);

  // Silent tab death during live sync surfaces disconnected=true
  const dropped = await h.client.sendPattern({
    action: "live",
    fetchPatterns: async () => sampleResult(),
  });
  assert.equal(dropped.ok, false);
  assert.equal(dropped.disconnected, true);

  // Empty batch returns clean error without sending empty chunk
  assert.equal(h.client.prepareLiveTabOnUserClick().ok, true);
  h.emitBroadcast({
    channel: GLASSURE_BRIDGE_CHANNEL,
    version: GLASSURE_BRIDGE_VERSION,
    type: "glassure:ready",
    instanceId: "live-2",
    mode: "jupyter",
  });
  const postedBefore = h.postedBroadcast.length;
  const emptyBatch = await h.client.sendBatch({
    fetchChunk: async () => ({
      q: [],
      frames: [],
      startIndex: 0,
      totalFrames: 0,
      hasMore: false,
      wavelengthAngstrom: 0.4,
      batchBackgroundApplied: false,
      normalized: false,
    }),
  });
  assert.equal(emptyBatch.ok, false);
  assert.match(emptyBatch.error, /No batch profiles/i);
  assert.equal(h.postedBroadcast.length, postedBefore);
  h.client.dispose();
});

test("canSendPatternToGlassure and hasActiveGlassureBackground handle imported patternPath, patternUnit, and combinations accurately", () => {
  const baseState = {
    calibrated: false,
    hasImage: true,
    unit: "2th_deg",
    combination: { patterns: false, cakes: false, ready: false },
    integration: {
      patternName: "ceo2",
      patternPath: "",
      imageBackground: { filename: null, scale: 1, offset: 0 },
      patternBackground: { enabled: false, overlay: false },
      overlays: [],
    },
  };

  // Uncalibrated live image: disabled even in q_A^-1
  assert.equal(
    canSendPatternToGlassure({ ...baseState, unit: "q_A^-1" }, true, "q_A^-1"),
    false,
  );
  // Imported Q pattern over an existing uncalibrated image: allowed when patternUnit !== 2th_deg
  assert.equal(
    canSendPatternToGlassure(
      {
        ...baseState,
        integration: {
          ...baseState.integration,
          patternPath: "/tmp/imported.xy",
        },
      },
      true,
      "q_A^-1",
    ),
    true,
  );
  // Imported 2theta pattern without calibration: blocked
  assert.equal(
    canSendPatternToGlassure(
      {
        ...baseState,
        integration: {
          ...baseState.integration,
          patternPath: "/tmp/imported.xy",
        },
      },
      true,
      "2th_deg",
    ),
    false,
  );
  // Combination mode checks combination.ready
  assert.equal(
    canSendPatternToGlassure(
      {
        ...baseState,
        combination: { patterns: true, cakes: false, ready: true },
      },
      false,
    ),
    true,
  );
  assert.equal(
    canSendPatternToGlassure(
      {
        ...baseState,
        combination: { patterns: true, cakes: false, ready: false },
      },
      true,
    ),
    false,
  );

  // hasActiveGlassureBackground: ignores 2D image background when imported pattern is active, and is not unconditionally true in combination mode
  assert.equal(
    hasActiveGlassureBackground({
      ...baseState,
      combination: { patterns: true, cakes: false, ready: true },
    }),
    false,
  );
  assert.equal(
    hasActiveGlassureBackground({
      ...baseState,
      integration: {
        ...baseState.integration,
        patternPath: "/tmp/imported.xy",
        imageBackground: { filename: "/tmp/bkg.tif", scale: 1, offset: 0 },
      },
    }),
    false,
  );
  assert.equal(
    hasActiveGlassureBackground({
      ...baseState,
      integration: {
        ...baseState.integration,
        imageBackground: {
          filename: "/tmp/bkg.tif",
          enabled: false,
          scale: 1,
          offset: 0,
        },
      },
    }),
    false,
  );
  assert.equal(
    hasActiveGlassureBackground({
      ...baseState,
      integration: {
        ...baseState.integration,
        imageBackground: {
          filename: "/tmp/bkg.tif",
          enabled: true,
          scale: 1,
          offset: 0,
        },
      },
    }),
    true,
  );
  assert.equal(
    hasActiveGlassureBackground({
      ...baseState,
      integration: {
        ...baseState.integration,
        patternPath: "/tmp/imported.xy",
        patternBackground: { enabled: true, overlay: false },
      },
    }),
    true,
  );
});

test("resolveBootstrapGlassureUrl rewrites loopback ports on JupyterHub proxy and keeps localhost direct", () => {
  const jhubUrl = resolveBootstrapGlassureUrl(
    "http://127.0.0.1:8766/?token=secret123",
    "https://max-jhub.desy.de/user/alice/proxy/8765/?token=dioptas",
  );
  assert.equal(
    jhubUrl?.href,
    "https://max-jhub.desy.de/user/alice/proxy/8766/?token=secret123",
  );

  const localUrl = resolveBootstrapGlassureUrl(
    "http://127.0.0.1:8766/?token=secret123",
    "http://127.0.0.1:8765/?token=dioptas",
  );
  assert.equal(localUrl?.href, "http://127.0.0.1:8766/?token=secret123");

  const relUrl = resolveBootstrapGlassureUrl(
    "../8766/?token=secret123",
    "https://max-jhub.desy.de/user/alice/proxy/8765/",
  );
  assert.equal(
    relUrl?.href,
    "https://max-jhub.desy.de/user/alice/proxy/8766/?token=secret123",
  );
});

test("auto mode uses paired bootstrapGlassureUrl for both JupyterHub same-origin and local cross-origin", () => {
  const jhub = createHarness({
    locationHref: () =>
      "https://max-jhub.desy.de/user/alice/proxy/8765/?token=dioptas",
    bootstrapGlassureUrl: () => "http://127.0.0.1:8766/?token=glassure",
  });
  const jhubSnap = jhub.client.getSnapshot();
  assert.equal(jhubSnap.available, true);
  assert.equal(jhubSnap.transport, "same-origin");
  assert.equal(
    jhubSnap.targetUrl,
    "https://max-jhub.desy.de/user/alice/proxy/8766/?token=glassure",
  );
  jhub.client.dispose();

  const local = createHarness({
    locationHref: () => "http://127.0.0.1:8765/?token=dioptas",
    bootstrapGlassureUrl: () => "http://127.0.0.1:8766/?token=glassure",
  });
  const localSnap = local.client.getSnapshot();
  assert.equal(localSnap.available, true);
  assert.equal(localSnap.transport, "cross-origin");
  assert.equal(localSnap.targetUrl, "http://127.0.0.1:8766/?token=glassure");
  local.client.dispose();
});
