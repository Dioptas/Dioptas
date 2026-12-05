import assert from "node:assert/strict";
import { test } from "node:test";
import {
  ServerConnectionError,
  WebSocketTransport,
  encodeMetadataPacket,
  formatWebFetchError,
  readWebFetchError,
  resolveWebSocketUrl,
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
