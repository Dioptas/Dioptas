import assert from "node:assert/strict";
import { test } from "node:test";
import {
  ServerConnectionError,
  WebSocketTransport,
  encodeMetadataPacket,
  formatWebFetchError,
  readWebFetchError,
  recordChunkedThroughput,
  resetAdaptiveProgressiveState,
  resetDecodeWorkerForTests,
  resolveWebSocketUrl,
  shouldRequestProgressive,
  subscribeTransferStatus,
  upscaleBlockMeanPreview,
} from "../src/webTransport.ts";

function frameReply(id, payloadBuffer) {
  const payload = new Uint8Array(payloadBuffer);
  const frame = new Uint8Array(9 + payload.byteLength);
  const view = new DataView(frame.buffer);
  view.setUint32(0, id >>> 0, true);
  view.setUint32(4, Math.floor(id / 0x1_0000_0000) >>> 0, true);
  view.setUint8(8, 0);
  frame.set(payload, 9);
  return frame.buffer;
}

function createFakeWebSocketClass(onCreate) {
  return class FakeWebSocket {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
    readyState = FakeWebSocket.CONNECTING;
    binaryType = "blob";
    onopen = null;
    onerror = null;
    onclose = null;
    onmessage = null;
    sent = [];
    constructor(url) {
      this.url = url;
      onCreate(this);
    }
    send(data) {
      this.sent.push(JSON.parse(data));
      this.onSend?.(this.sent.at(-1));
    }
    open() {
      this.readyState = FakeWebSocket.OPEN;
      this.onopen?.();
    }
    close() {
      this.readyState = FakeWebSocket.CLOSED;
      this.onclose?.();
    }
    fail() {
      this.readyState = FakeWebSocket.CLOSED;
      this.onerror?.();
    }
    deliver(id, result) {
      const data = frameReply(id, encodeMetadataPacket(result));
      this.onmessage?.({ data });
    }
  };
}

test("resolveWebSocketUrl enables progressive by default and opts out with ?progressive=0", () => {
  const prevWindow = globalThis.window;
  try {
    globalThis.window = {
      location: {
        href: "https://host.example/user/alice/proxy/8080/?token=abc",
        search: "?token=abc",
      },
    };
    const defaultUrl = new URL(resolveWebSocketUrl());
    assert.equal(defaultUrl.protocol, "wss:");
    assert.equal(defaultUrl.searchParams.get("bf16"), "1");
    assert.equal(defaultUrl.searchParams.get("progressive"), "1");

    globalThis.window = {
      location: {
        href: "https://host.example/user/alice/proxy/8080/?token=abc&progressive=0",
        search: "?token=abc&progressive=0",
      },
    };
    const optOutUrl = new URL(resolveWebSocketUrl());
    assert.equal(optOutUrl.searchParams.get("progressive"), null);
  } finally {
    globalThis.window = prevWindow;
  }
});

test("readWebFetchError and formatWebFetchError normalize gateway outages, HTML pages, and Safari Load failed", async () => {
  const err502 = await readWebFetchError(
    new Response("<html><body>502 Bad Gateway</body></html>", {
      status: 502,
      headers: { "content-type": "text/html" },
    }),
  );
  assert.ok(err502 instanceof ServerConnectionError);
  assert.equal(err502.reason, "unreachable");
  assert.match(err502.message, /HTTP 502/);

  const errHtml = await readWebFetchError(
    new Response("<!-- proxy --><div>Oops</div>", {
      status: 500,
      headers: { "content-type": "text/html; charset=utf-8" },
    }),
    "Upload failed (HTTP 500)",
  );
  assert.equal(errHtml.message, "Upload failed (HTTP 500)");

  const errPlain = await readWebFetchError(
    new Response("Permission denied", {
      status: 403,
      headers: { "content-type": "text/plain" },
    }),
  );
  assert.equal(errPlain.message, "Permission denied");

  assert.match(
    formatWebFetchError(new TypeError("Load failed")),
    /Cannot reach the background Dioptas server/,
  );
  assert.match(
    formatWebFetchError(new TypeError("Failed to fetch")),
    /Cannot reach the background Dioptas server/,
  );
  assert.equal(formatWebFetchError(new Error("Custom error")), "Custom error");
});

test("WebSocketTransport retries read-only calls once on stale socket drop and isolates stale onclose from newer sockets", async () => {
  const prevWindow = globalThis.window;
  const prevWebSocket = globalThis.WebSocket;
  const sockets = [];
  try {
    globalThis.window = {
      location: {
        href: "http://127.0.0.1:8080/",
        search: "",
      },
    };
    globalThis.WebSocket = createFakeWebSocketClass((ws) => {
      sockets.push(ws);
      const index = sockets.length;
      if (index === 1) {
        let count = 0;
        ws.onSend = (req) => {
          count += 1;
          if (count === 1) {
            queueMicrotask(() => ws.deliver(req.id, { ok: true }));
          } else {
            // Simulate an idle proxy socket closing as soon as the hover request is sent.
            queueMicrotask(() => ws.close());
          }
        };
      } else if (index === 2) {
        ws.onSend = (req) => {
          queueMicrotask(() =>
            ws.deliver(req.id, { ok: true, pixel: { x: 4, y: 5 } }),
          );
        };
      }
      queueMicrotask(() => ws.open());
    });

    const transport = new WebSocketTransport();
    await transport.invoke("state", {}, [], {});

    // Now socket 1 drops during `pixel`; transport transparently retries on socket 2.
    const packet = await transport.invoke("pixel", { x: 4, y: 5 }, [], {});
    assert.equal(sockets.length, 2);
    const headerLen = new DataView(packet).getUint32(0, true);
    const header = JSON.parse(
      new TextDecoder().decode(new Uint8Array(packet, 4, headerLen)),
    );
    assert.equal(header.result.ok, true);
    assert.deepEqual(header.result.pixel, { x: 4, y: 5 });

    // Stale socket 1 firing onclose/onmessage again must not disturb active socket 2.
    const pendingOnSocket2 = transport.invoke("pixel", { x: 9, y: 9 }, [], {});
    sockets[0].close();
    const packet2 = await pendingOnSocket2;
    assert.ok(packet2.byteLength > 4);
  } finally {
    globalThis.window = prevWindow;
    globalThis.WebSocket = prevWebSocket;
  }
});

test("WebSocketTransport does not misclassify JSON serialization errors as server disconnects", async () => {
  const prevWindow = globalThis.window;
  const prevWebSocket = globalThis.WebSocket;
  try {
    globalThis.window = {
      location: { href: "http://127.0.0.1:8080/", search: "" },
    };
    globalThis.WebSocket = createFakeWebSocketClass((ws) => {
      queueMicrotask(() => ws.open());
    });
    const transport = new WebSocketTransport();
    const circular = {};
    circular.self = circular;
    await assert.rejects(
      transport.invoke("pixel", circular, [], {}),
      (err) =>
        err instanceof TypeError && !(err instanceof ServerConnectionError),
    );
  } finally {
    globalThis.window = prevWindow;
    globalThis.WebSocket = prevWebSocket;
  }
});

test("upscaleBlockMeanPreview bilinearly upsamples 2x2 means and isolates NaN blocks", () => {
  const f32ToBf16 = (v) => {
    const buf = new ArrayBuffer(4);
    new DataView(buf).setFloat32(0, v, true);
    return new DataView(buf).getUint32(0, true) >>> 16;
  };
  // 2x2 preview -> 4x4 output with values [[0, 100], [200, 300]]
  const preview = new Uint16Array([
    f32ToBf16(0),
    f32ToBf16(100),
    f32ToBf16(200),
    f32ToBf16(300),
  ]);
  const dst = new ArrayBuffer(4 * 4 * 4);
  upscaleBlockMeanPreview(new DataView(preview.buffer), 4, 4, dst);
  const out = new Float32Array(dst);
  // Corners match preview corners exactly.
  assert.equal(out[0], 0);
  assert.equal(out[3], 100);
  assert.equal(out[12], 200);
  assert.equal(out[15], 300);
  // Interior pixel (r=1, c=1) has sx=0.25, sy=0.25 -> 0.75*(0.75*0 + 0.25*100) + 0.25*(0.75*200 + 0.25*300) = 75.
  assert.ok(Math.abs(out[1 * 4 + 1] - 75) < 1.5, `expected ~75, got ${out[5]}`);

  // NaN in block (0, 1) must not bleed into block (0, 0) pixels.
  const nanPreview = new Uint16Array([
    f32ToBf16(40),
    0x7fc0, // quiet NaN
    f32ToBf16(40),
    f32ToBf16(40),
  ]);
  const nanDst = new ArrayBuffer(4 * 4 * 4);
  upscaleBlockMeanPreview(new DataView(nanPreview.buffer), 4, 4, nanDst);
  const nanOut = new Float32Array(nanDst);
  assert.equal(nanOut[0], 40);
  assert.equal(nanOut[1], 40);
  assert.ok(Number.isNaN(nanOut[2]));
  assert.ok(Number.isNaN(nanOut[3]));

  // Odd 3x3 output from 2x2 preview stays finite and in bounds.
  const oddDst = new ArrayBuffer(3 * 3 * 4);
  upscaleBlockMeanPreview(new DataView(preview.buffer), 3, 3, oddDst);
  const oddOut = new Float32Array(oddDst);
  assert.equal(oddOut.length, 9);
  assert.ok(oddOut.every((v) => Number.isFinite(v)));
});

test("upscaleBlockMeanPreview supports 4x4 block-mean previews (bf16-p4m)", () => {
  const f32ToBf16 = (v) => {
    const buf = new ArrayBuffer(4);
    new DataView(buf).setFloat32(0, v, true);
    return new DataView(buf).getUint32(0, true) >>> 16;
  };
  // 2x2 preview representing an 8x8 image with blockSize=4
  const preview = new Uint16Array([
    f32ToBf16(0),
    f32ToBf16(100),
    f32ToBf16(200),
    f32ToBf16(300),
  ]);
  const dst = new ArrayBuffer(8 * 8 * 4);
  upscaleBlockMeanPreview(new DataView(preview.buffer), 8, 8, dst, 4);
  const out = new Float32Array(dst);
  assert.equal(out[0], 0);
  assert.equal(out[7], 100);
  assert.equal(out[7 * 8], 200);
  assert.equal(out[7 * 8 + 7], 300);
  // NaN isolation for block (0, 1) at columns 4..7, rows 0..3.
  const nanPreview = new Uint16Array([
    f32ToBf16(40),
    0x7fc0,
    f32ToBf16(40),
    f32ToBf16(40),
  ]);
  const nanDst = new ArrayBuffer(8 * 8 * 4);
  upscaleBlockMeanPreview(new DataView(nanPreview.buffer), 8, 8, nanDst, 4);
  const nanOut = new Float32Array(nanDst);
  assert.equal(nanOut[0], 40);
  assert.equal(nanOut[3], 40);
  assert.ok(Number.isNaN(nanOut[4]));
  assert.ok(Number.isNaN(nanOut[7]));

  // Odd 7x5 output stays finite and in bounds.
  const oddDst = new ArrayBuffer(7 * 5 * 4);
  upscaleBlockMeanPreview(new DataView(preview.buffer), 7, 5, oddDst, 4);
  const oddOut = new Float32Array(oddDst);
  assert.equal(oddOut.length, 35);
  assert.ok(oddOut.every((v) => Number.isFinite(v)));
});

test("adaptive progressive mode starts enabled for pattern-first streaming, uses hysteresis, and respects URL overrides", () => {
  const prevWindow = globalThis.window;
  try {
    resetAdaptiveProgressiveState();
    globalThis.window = {
      location: { href: "http://127.0.0.1:8080/", search: "" },
    };
    assert.equal(shouldRequestProgressive(), true);

    // Fast LAN transfers (4 MiB in 50 ms = 80 MB/s) push EMA >= 25 MB/s and turn auto-progressive off.
    recordChunkedThroughput(4 * 1024 * 1024, 50);
    recordChunkedThroughput(4 * 1024 * 1024, 50);
    assert.equal(shouldRequestProgressive(), false);

    // Slow VPN transfers (4 MiB in 1000 ms = 4 MB/s) drop EMA below 15 MB/s and enable progressive.
    recordChunkedThroughput(4 * 1024 * 1024, 1000);
    recordChunkedThroughput(4 * 1024 * 1024, 1000);
    recordChunkedThroughput(4 * 1024 * 1024, 1000);
    assert.equal(shouldRequestProgressive(), true);

    // Hysteresis: a 20 MB/s transfer stays progressive while below 25 MB/s.
    recordChunkedThroughput(4 * 1024 * 1024, 200);
    assert.equal(shouldRequestProgressive(), true);

    // URL override `?progressive=0` forces off even on slow links.
    globalThis.window = {
      location: {
        href: "http://127.0.0.1:8080/?progressive=0",
        search: "?progressive=0",
      },
    };
    assert.equal(shouldRequestProgressive(), false);

    // Fast transfers push EMA >= 25 MB/s and disable auto-progressive.
    globalThis.window = {
      location: { href: "http://127.0.0.1:8080/", search: "" },
    };
    recordChunkedThroughput(4 * 1024 * 1024, 50);
    recordChunkedThroughput(4 * 1024 * 1024, 50);
    assert.equal(shouldRequestProgressive(), false);

    // URL override `?progressive=1` forces on even on fast links.
    globalThis.window = {
      location: {
        href: "http://127.0.0.1:8080/?progressive=1",
        search: "?progressive=1",
      },
    };
    assert.equal(shouldRequestProgressive(), true);
  } finally {
    resetAdaptiveProgressiveState();
    globalThis.window = prevWindow;
  }
});

function frameChunk(id, flags, chunkIndex, totalChunks, slice) {
  const frame = new Uint8Array(17 + slice.byteLength);
  const view = new DataView(frame.buffer);
  view.setUint32(0, id >>> 0, true);
  view.setUint32(4, Math.floor(id / 0x1_0000_0000) >>> 0, true);
  view.setUint8(8, flags);
  view.setUint32(9, chunkIndex, true);
  view.setUint32(13, totalChunks, true);
  frame.set(slice, 17);
  return frame.buffer;
}

test("chunked live_stream_poll suppresses transfer status while open_image emits active and clear updates", async () => {
  const prevWindow = globalThis.window;
  const prevWs = globalThis.WebSocket;
  const sockets = [];
  globalThis.window = {
    location: { href: "http://127.0.0.1:8080/", search: "" },
  };
  globalThis.WebSocket = createFakeWebSocketClass((ws) => {
    sockets.push(ws);
    queueMicrotask(() => ws.open());
  });
  const statuses = [];
  const unsubscribe = subscribeTransferStatus((status) =>
    statuses.push(status),
  );
  try {
    const transport = new WebSocketTransport();

    // Chunked live_stream_poll reply: must stay quiet (no active transfer overlay).
    statuses.length = 0;
    const pollPromise = transport.invoke("live_stream_poll", {}, [], {});
    await new Promise((r) => setTimeout(r, 0));
    const ws = sockets[0];
    const pollReq = ws.sent.find((m) => m.action === "live_stream_poll");
    const pollPacket = new Uint8Array(
      encodeMetadataPacket({ ok: true, revision: 1 }),
    );
    const pollSplit = Math.floor(pollPacket.byteLength / 2);
    ws.onmessage({
      data: frameChunk(pollReq.id, 2, 0, 2, pollPacket.subarray(0, pollSplit)),
    });
    ws.onmessage({
      data: frameChunk(pollReq.id, 2, 1, 2, pollPacket.subarray(pollSplit)),
    });
    await pollPromise;
    assert.equal(
      statuses.some((s) => s?.active),
      false,
      "live_stream_poll chunks should not emit active transfer status",
    );

    // Chunked open_image reply: must emit active chunk progress and then null when complete.
    statuses.length = 0;
    const openPromise = transport.invoke(
      "open_image",
      { path: "foo.tif" },
      [],
      {},
    );
    await new Promise((r) => setTimeout(r, 0));
    const openReq = ws.sent.find((m) => m.action === "open_image");
    const openPacket = new Uint8Array(
      encodeMetadataPacket({ ok: true, revision: 2 }),
    );
    const openSplit = Math.floor(openPacket.byteLength / 2);
    ws.onmessage({
      data: frameChunk(openReq.id, 2, 0, 2, openPacket.subarray(0, openSplit)),
    });
    assert.equal(statuses.at(-1)?.active, true);
    assert.equal(statuses.at(-1)?.received, 1);
    assert.equal(statuses.at(-1)?.total, 2);
    ws.onmessage({
      data: frameChunk(openReq.id, 2, 1, 2, openPacket.subarray(openSplit)),
    });
    await openPromise;
    assert.equal(statuses.at(-1), null);
  } finally {
    unsubscribe();
    globalThis.WebSocket = prevWs;
    globalThis.window = prevWindow;
  }
});

test("pending progressive pass does not block validation_position RPC delivery", async () => {
  const prevWindow = globalThis.window;
  const prevWs = globalThis.WebSocket;
  const sockets = [];
  globalThis.window = {
    location: { href: "http://127.0.0.1:8080/", search: "" },
  };
  globalThis.WebSocket = createFakeWebSocketClass((ws) => {
    sockets.push(ws);
    queueMicrotask(() => ws.open());
  });
  try {
    const transport = new WebSocketTransport();
    const firstPromise = transport.invoke("state", {}, [], {});
    await new Promise((r) => setTimeout(r, 0));
    const ws = sockets[0];
    ws.deliver(ws.sent[0].id, { ok: true });
    await firstPromise;

    // Stall progressiveDecodeChain and also push a progressive frame (flags === 4);
    // validation_position on decodeChain must still resolve immediately without waiting.
    const events = [];
    transport.progressiveDecodeChain = new Promise((resolve) => {
      setTimeout(() => {
        events.push("progressive-settled");
        resolve();
      }, 60);
    });
    const progFrame = new Uint8Array(9);
    new DataView(progFrame.buffer).setUint8(8, 4);
    ws.onmessage({ data: progFrame.buffer });

    const rpcPromise = transport.invoke(
      "validation_position",
      { tth: 10.0 },
      [],
      {},
    );
    await new Promise((r) => setTimeout(r, 0));
    const rpcReq = ws.sent.at(-1);
    ws.deliver(rpcReq.id, { ok: true, pos: 10.0 });
    await rpcPromise;
    events.push("rpc-resolved");

    await transport.progressiveDecodeChain;
    assert.deepEqual(events, ["rpc-resolved", "progressive-settled"]);
  } finally {
    globalThis.WebSocket = prevWs;
    globalThis.window = prevWindow;
  }
});

test("interleaved RPC does not clear active chunk transfer status, and onclose clears it", async () => {
  const prevWindow = globalThis.window;
  const prevWs = globalThis.WebSocket;
  const sockets = [];
  globalThis.window = {
    location: { href: "http://127.0.0.1:8080/", search: "" },
  };
  globalThis.WebSocket = createFakeWebSocketClass((ws) => {
    sockets.push(ws);
    queueMicrotask(() => ws.open());
  });
  const statuses = [];
  const unsubscribe = subscribeTransferStatus((status) =>
    statuses.push(status),
  );
  try {
    const transport = new WebSocketTransport();
    const openPromise = transport.invoke(
      "open_image",
      { path: "big.tif" },
      [],
      {},
    );
    await new Promise((r) => setTimeout(r, 0));
    const ws = sockets[0];
    const openReq = ws.sent.find((m) => m.action === "open_image");
    const openPacket = new Uint8Array(encodeMetadataPacket({ ok: true }));
    const openSplit = Math.floor(openPacket.byteLength / 2);

    // First chunk activates transfer status for open_image.
    statuses.length = 0;
    ws.onmessage({
      data: frameChunk(openReq.id, 2, 0, 2, openPacket.subarray(0, openSplit)),
    });
    assert.deepEqual(statuses.at(-1), { active: true, received: 1, total: 2 });

    // Interleaved single-frame pixel RPC completes while open_image is mid-transfer.
    const pixelPromise = transport.invoke("pixel", { x: 1, y: 2 }, [], {});
    await new Promise((r) => setTimeout(r, 0));
    const pixelReq = ws.sent.find((m) => m.action === "pixel");
    ws.deliver(pixelReq.id, { ok: true, pixel: { x: 1, y: 2 } });
    await pixelPromise;
    assert.deepEqual(
      statuses.at(-1),
      { active: true, received: 1, total: 2 },
      "unrelated RPC completion must not clear active chunk transfer status",
    );

    // Mid-transfer disconnect rejects openPromise and clears transfer status to null.
    ws.close();
    await assert.rejects(openPromise, /Lost connection/);
    assert.equal(statuses.at(-1), null);
  } finally {
    unsubscribe();
    globalThis.WebSocket = prevWs;
    globalThis.window = prevWindow;
  }
});

test("decode worker handshake delays blob revocation until ready and handles fallback without recursion", async () => {
  const prevWindow = globalThis.window;
  const prevWs = globalThis.WebSocket;
  const prevWorker = globalThis.Worker;
  const prevCreate = URL.createObjectURL;
  const prevRevoke = URL.revokeObjectURL;

  const createdWorkers = [];
  const revokedUrls = [];
  let blobUrlCounter = 0;

  class MockWorker {
    onmessage = null;
    onerror = null;
    onmessageerror = null;
    posted = [];
    terminated = false;
    constructor(url) {
      this.url = url;
      createdWorkers.push(this);
    }
    postMessage(msg) {
      this.posted.push(msg);
      queueMicrotask(() => {
        this.onmessage?.({
          data: {
            id: msg.id,
            ok: false,
            fallback: true,
            body: msg.body,
          },
        });
      });
    }
    terminate() {
      this.terminated = true;
    }
  }

  globalThis.window = {
    location: { href: "http://127.0.0.1:8080/", search: "" },
  };
  const sockets = [];
  globalThis.WebSocket = createFakeWebSocketClass((ws) => {
    sockets.push(ws);
    queueMicrotask(() => ws.open());
  });
  globalThis.Worker = MockWorker;
  URL.createObjectURL = () => `blob:mock-${++blobUrlCounter}`;
  URL.revokeObjectURL = (url) => revokedUrls.push(url);

  try {
    resetDecodeWorkerForTests();
    const transport = new WebSocketTransport();
    const bigResult = { ok: true, pad: "x".repeat(40000) };

    // 1. First >= 32 KiB message spawns the worker and falls back cleanly while booting;
    // the blob URL must NOT be revoked before "ready".
    const p1 = transport.invoke("state", {}, [], {});
    await new Promise((r) => setTimeout(r, 0));
    const ws = sockets[0];
    ws.deliver(ws.sent.at(-1).id, bigResult);
    const r1 = await p1;
    assert.ok(r1.byteLength > 32768);
    assert.equal(createdWorkers.length, 1);
    assert.equal(revokedUrls.length, 0);
    assert.equal(createdWorkers[0].posted.length, 0);

    // 2. Worker posts ready -> blob URL is revoked, and next >= 32 KiB message routes to worker,
    // which returns fallback: true -> worker is terminated and message decodes without recursion.
    createdWorkers[0].onmessage?.({ data: { id: 0, kind: "ready" } });
    assert.deepEqual(revokedUrls, ["blob:mock-1"]);

    const p2 = transport.invoke("state", {}, [], {});
    await new Promise((r) => setTimeout(r, 0));
    ws.deliver(ws.sent.at(-1).id, bigResult);
    const r2 = await p2;
    assert.ok(r2.byteLength > 32768);
    assert.equal(createdWorkers[0].posted.length, 1);
    assert.equal(createdWorkers[0].terminated, true);

    // 3. Subsequent >= 32 KiB calls bypass the disabled worker directly.
    const p3 = transport.invoke("state", {}, [], {});
    await new Promise((r) => setTimeout(r, 0));
    ws.deliver(ws.sent.at(-1).id, bigResult);
    const r3 = await p3;
    assert.ok(r3.byteLength > 32768);
    assert.equal(createdWorkers.length, 1);
    assert.equal(createdWorkers[0].posted.length, 1);
  } finally {
    resetDecodeWorkerForTests();
    URL.createObjectURL = prevCreate;
    URL.revokeObjectURL = prevRevoke;
    globalThis.Worker = prevWorker;
    globalThis.WebSocket = prevWs;
    globalThis.window = prevWindow;
  }
});
