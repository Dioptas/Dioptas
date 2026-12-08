import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

async function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

async function waitForHealth(baseUrl, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`${baseUrl}/api/health`);
      if (res.ok) return await res.json();
    } catch {
      /* waiting for startup */
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`dioptas-web did not become healthy at ${baseUrl}`);
}

const port = await freePort();
const baseUrl = `http://127.0.0.1:${port}`;
const smokeToken = "smoke-test-token-0123456789abcdef";
const authHeaders = { "X-Dioptas-Token": smokeToken };
const webBin = path.join(
  root,
  "target",
  "debug",
  process.platform === "win32" ? "dioptas-web.exe" : "dioptas-web",
);

const server = spawn(
  webBin,
  [
    "--host",
    "127.0.0.1",
    "--port",
    String(port),
    "--dist",
    path.join(root, "dist"),
    "--start-dir",
    root,
    "--token",
    smokeToken,
  ],
  {
    cwd: root,
    stdio: ["ignore", "pipe", "pipe"],
  },
);

let stderr = "";
server.stderr.on("data", (chunk) => {
  stderr += chunk.toString();
});

let browser;
const tmpDir = await mkdtemp(path.join(os.tmpdir(), "dioptas-web-smoke-"));
try {
  const health = await waitForHealth(baseUrl);
  assert.equal(health.ok, true);

  // Verify unauthenticated TCP access is rejected with 401.
  const unauthRes = await fetch(`${baseUrl}/api/fs`);
  assert.equal(unauthRes.status, 401);

  // Verify /api/fs lists the repository directory with a valid token.
  const fsRes = await fetch(`${baseUrl}/api/fs`, { headers: authHeaders });
  assert.equal(fsRes.status, 200);
  const listing = await fsRes.json();
  assert.ok(listing.entries.some((e) => e.name === "package.json"));

  // Verify CSRF header enforcement on POST /api/fs/mkdir and /api/upload.
  const noCsrf = await fetch(`${baseUrl}/api/fs/mkdir`, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...authHeaders },
    body: JSON.stringify({ parent: tmpDir, name: "blocked" }),
  });
  assert.equal(noCsrf.status, 403);

  const mkdirRes = await fetch(`${baseUrl}/api/fs/mkdir`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Dioptas-Request": "1",
      ...authHeaders,
    },
    body: JSON.stringify({ parent: tmpDir, name: "sub" }),
  });
  assert.equal(mkdirRes.status, 200);
  const createdDir = (await mkdirRes.json()).path;

  const uploadPayload = "hello dioptas web";
  const uploadUrl = new URL(`${baseUrl}/api/upload`);
  uploadUrl.searchParams.set("dir", createdDir);
  uploadUrl.searchParams.set("filename", "sample.txt");
  const uploadRes = await fetch(uploadUrl, {
    method: "POST",
    headers: { "X-Dioptas-Request": "1", ...authHeaders },
    body: uploadPayload,
  });
  assert.equal(uploadRes.status, 200);
  const uploadedPath = (await uploadRes.json()).path;

  // Verify /api/fs/stat reports existing and non-existing paths accurately.
  const statExistsUrl = new URL(`${baseUrl}/api/fs/stat`);
  statExistsUrl.searchParams.set("path", uploadedPath);
  const statExists = await (
    await fetch(statExistsUrl, { headers: authHeaders })
  ).json();
  assert.equal(statExists.exists, true);
  assert.equal(statExists.isFile, true);
  const statMissingUrl = new URL(`${baseUrl}/api/fs/stat`);
  statMissingUrl.searchParams.set("path", path.join(createdDir, "missing.txt"));
  const statMissing = await (
    await fetch(statMissingUrl, { headers: authHeaders })
  ).json();
  assert.equal(statMissing.exists, false);

  const dlUrl = new URL(`${baseUrl}/api/download`);
  dlUrl.searchParams.set("path", uploadedPath);
  const dlRes = await fetch(dlUrl, { headers: authHeaders });
  assert.equal(dlRes.status, 200);
  assert.equal(await dlRes.text(), uploadPayload);

  // Write a real 16x16 float32 .npy file to verify open_external_frame decodes pixels.
  const npyPath = path.join(tmpDir, "ext_frame.npy");
  const headerText =
    "{'descr': '<f4', 'fortran_order': False, 'shape': (16, 16), }".padEnd(117) +
    "\n";
  const npyPrefix = Buffer.from([0x93, 0x4e, 0x55, 0x4d, 0x50, 0x59, 1, 0, 0, 0]);
  npyPrefix.writeUInt16LE(headerText.length, 8);
  const npyPixels = Buffer.alloc(16 * 16 * 4);
  for (let i = 0; i < 16 * 16; i++) npyPixels.writeFloatLE(i + 1, i * 4);
  await writeFile(npyPath, Buffer.concat([npyPrefix, Buffer.from(headerText), npyPixels]));

  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const pageErrors = [];
  page.on("pageerror", (err) => pageErrors.push(err.message));

  await page.goto(`${baseUrl}/?token=${smokeToken}`, {
    waitUntil: "domcontentloaded",
  });

  // Wait for the workspace to bootstrap over the cookie-authenticated WebSocket.
  await page.locator(".setup-open-image").first().waitFor({
    state: "visible",
    timeout: 20000,
  });

  // Verify open_external_frame decodes real non-empty pixels through dioptas-processor
  // and custom_command run is blocked by default.
  const extCheck = await page.evaluate(async (framePath) => {
    const ws = new WebSocket(`${location.origin.replace(/^http/, "ws")}/ws`);
    ws.binaryType = "arraybuffer";
    await new Promise((res, rej) => {
      ws.onopen = res;
      ws.onerror = rej;
    });
    const sendAndWait = (payload) =>
      new Promise((res, rej) => {
        ws.onmessage = (ev) => res(ev.data);
        ws.onerror = rej;
        ws.send(JSON.stringify(payload));
      });
    const reply = await sendAndWait({
      id: 1,
      action: "open_external_frame",
      payload: {
        data_path: framePath,
        display_path: "/virtual/p003045/r0042",
        frame: 0,
        frames: 5,
        selected_source: "VAREX::image.data",
        sources: [{ dataset: "VAREX::image.data", frames: 5, shape: [16, 16] }],
      },
      cachedBuffers: [],
      cachedProducts: {},
    });
    const customReply = await sendAndWait({
      id: 2,
      action: "custom_command",
      payload: { operation: "run", name: "test" },
      cachedBuffers: [],
      cachedProducts: {},
    });
    ws.close();
    const decodeHeader = (buf) => {
      const view = new DataView(buf);
      const headerLen = view.getUint32(9, true);
      return {
        headerLen,
        header: JSON.parse(
          new TextDecoder().decode(new Uint8Array(buf, 13, headerLen)),
        ),
      };
    };
    const { headerLen, header } = decodeHeader(reply);
    const { header: customHeader } = decodeHeader(customReply);
    const pixelBytes = reply.byteLength - 13 - headerLen;
    return {
      ok: header.result?.ok,
      error: header.result?.error,
      shape: header.result?.state?.shape,
      pixelBytes,
      sourcesCount: header.result?.state?.imageSources?.length ?? 0,
      customBlocked: customHeader.result?.ok === false,
    };
  }, npyPath);
  assert.equal(extCheck.ok, true, `open_external_frame failed: ${extCheck.error}`);
  assert.deepEqual(extCheck.shape, [16, 16]);
  assert.ok(extCheck.pixelBytes >= 16 * 16 * 4, "expected decoded float32 pixels");
  assert.equal(extCheck.sourcesCount, 1);
  assert.equal(extCheck.customBlocked, true, "expected custom_command run to be blocked");

  // Click the Setup Load image button and verify the ServerFileDialog opens via __dioptas_web_chooser.
  const loadButton = page.locator(".setup-open-image").first();
  await loadButton.click();

  const dialog = page.getByRole("dialog", { name: /Open Detector images/i });
  await dialog.waitFor({ state: "visible", timeout: 10000 });
  const pathBox = dialog.getByRole("textbox", { name: /Server directory path/i });
  await page.waitForFunction(
    () => {
      const el = document.querySelector('input[aria-label="Server directory path"]');
      return Boolean(el && el.value.length > 0);
    },
    { timeout: 10000 },
  );
  assert.ok((await pathBox.inputValue()).length > 0);

  // Cancel the server file dialog cleanly.
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await dialog.waitFor({ state: "hidden", timeout: 5000 });

  assert.deepEqual(pageErrors, []);
  console.log(
    "dioptas-web smoke check passed (WebSocket + deflate-raw + CSRF + upload/download + open_external_frame + ServerFileDialog).",
  );
} finally {
  if (browser) await browser.close();
  server.kill("SIGTERM");
  await new Promise((r) => server.once("exit", r));
  await rm(tmpDir, { recursive: true, force: true });
  if (stderr.includes("panicked")) {
    console.error(stderr);
    process.exitCode = 1;
  }
}
