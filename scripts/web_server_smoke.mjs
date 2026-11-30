import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import net from "node:net";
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
    "--example",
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
try {
  const health = await waitForHealth(baseUrl);
  assert.equal(health.ok, true);

  // Verify /api/fs lists the repository directory.
  const fsRes = await fetch(`${baseUrl}/api/fs`);
  assert.equal(fsRes.status, 200);
  const listing = await fsRes.json();
  assert.ok(listing.entries.some((e) => e.name === "package.json"));

  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const pageErrors = [];
  page.on("pageerror", (err) => pageErrors.push(err.message));

  await page.goto(`${baseUrl}/`, { waitUntil: "domcontentloaded" });

  // Wait for the example detector image to load over binary WebSocket.
  await page.waitForFunction(
    () => {
      const canvas = document.querySelector("canvas");
      return (
        Boolean(canvas && canvas.width > 0 && canvas.height > 0) &&
        document.title.includes("CeO2")
      );
    },
    { timeout: 20000 },
  );

  // Click the Setup Load image button and verify the ServerFileDialog opens via __dioptas_web_chooser.
  const loadButton = page.locator(".setup-open-image").first();
  await loadButton.click();

  const dialog = page.getByRole("dialog", { name: /Open Detector images/i });
  await dialog.waitFor({ state: "visible", timeout: 10000 });
  const pathBox = dialog.getByRole("textbox", { name: /Server directory path/i });
  assert.ok((await pathBox.inputValue()).length > 0);

  // Cancel the server file dialog cleanly.
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await dialog.waitFor({ state: "hidden", timeout: 5000 });

  assert.deepEqual(pageErrors, []);
  console.log("dioptas-web smoke check passed (WebSocket + WebGL + ServerFileDialog).");
} finally {
  if (browser) await browser.close();
  server.kill("SIGTERM");
  await new Promise((r) => server.once("exit", r));
  if (stderr.includes("panicked")) {
    console.error(stderr);
    process.exitCode = 1;
  }
}
