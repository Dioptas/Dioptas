// Check dispatch coverage of the legacy React backend contract without importing Python.
// Empty payloads deliberately exercise routes/validation, not scientific parity.
import assert from "node:assert/strict";
import { readFile, mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { nativeClient, root } from "./native_backend_client.mjs";

const archived = JSON.parse(
  await readFile(path.join(root, "legacy_command_inventory.json"), "utf8"),
);
assert.match(archived.sourceRevision, /^[a-f0-9]{40}$/);
const commands = new Set(archived.commands);
// Legacy commands intentionally retired in favor of explicit commands
// (e.g. `open_image` instead of bundled `example`).
const retired = new Set(["example"]);
const native = nativeClient();
const routed = [];
try {
  const host = await native.invoke("__host__");
  assert.equal(host.runtime, "rust");
  for (const command of [...commands]
    .sort()
    .filter((c) => c !== "cancel_refinement")) {
    const result = await native.invoke(command);
    if (retired.has(command)) {
      assert.equal(result.ok, false, `${command} should remain retired`);
      assert.match(String(result.error), /not migrated/);
      routed.push({ command, result: "retired" });
      continue;
    }
    assert(
      !String(result.error).includes("not migrated"),
      `${command}: ${result.error}`,
    );
    routed.push({ command, result: result.ok ? "accepted" : "validated" });
  }
  const opened = await native.invoke("open_image", {
    path: path.join(root, "tests/data/CeO2_Pilatus1M.tif"),
  });
  assert.equal(opened.ok, true, `open_image: ${opened.error}`);
  assert.equal((await native.invoke("cancel_refinement")).ok, true);
  routed.push({ command: "cancel_refinement", result: "accepted" });
  const unknown = await native.invoke("__unported_audit_command__");
  assert.equal(unknown.ok, false);
  assert.match(unknown.error, /not migrated/);
  const directory = path.join(root, "artifacts/default-backend");
  await mkdir(directory, { recursive: true });
  const receipt = {
    runtime: host.runtime,
    commands: routed.length,
    scope:
      "Dispatch/validation only; independent scientific parity checks remain separate.",
    routed,
  };
  await writeFile(
    path.join(directory, "commands.json"),
    JSON.stringify(receipt, null, 2) + "\n",
  );
  console.log(
    `All ${routed.length} legacy desktop commands have native dispatch routes.`,
  );
} finally {
  await native.close();
}
