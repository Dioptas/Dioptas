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
  resolveWebSocketUrl,
  shouldRequestProgressive,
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

test("resolveWebSocketUrl keeps progressive off by default and opts in with ?progressive=1", () => {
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
    assert.equal(defaultUrl.searchParams.get("progressive"), null);

    globalThis.window = {
      location: {
        href: "https://host.example/user/alice/proxy/8080/?token=abc&progressive=1",
        search: "?token=abc&progressive=1",
      },
    };
    const optInUrl = new URL(resolveWebSocketUrl());
    assert.equal(optInUrl.searchParams.get("progressive"), "1");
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
      (err) => err instanceof TypeError && !(err instanceof ServerConnectionError),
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

test("adaptive progressive mode enables on slow links, uses hysteresis, and respects URL overrides", () => {
  const prevWindow = globalThis.window;
  try {
    resetAdaptiveProgressiveState();
    globalThis.window = {
      location: { href: "http://127.0.0.1:8080/", search: "" },
    };
    assert.equal(shouldRequestProgressive(), false);

    // Fast LAN transfer (4 MiB in 50 ms = 80 MB/s) keeps progressive off.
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
      location: { href: "http://127.0.0.1:8080/?progressive=0", search: "?progressive=0" },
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
      location: { href: "http://127.0.0.1:8080/?progressive=1", search: "?progressive=1" },
    };
    assert.equal(shouldRequestProgressive(), true);
  } finally {
    resetAdaptiveProgressiveState();
    globalThis.window = prevWindow;
  }
});
