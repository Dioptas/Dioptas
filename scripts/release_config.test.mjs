import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  buildEnvironment,
  signatureDetails,
  requireDeveloperId,
  releaseConfig,
  version,
} from "./release_config.mjs";

test("release identity is separate from previews and retains the complete main-window configuration", () => {
  const preview = JSON.parse(
    readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url)),
  );
  assert.notEqual(releaseConfig.identifier, preview.identifier);
  assert.notEqual(releaseConfig.identifier, "com.dioptas.Dioptas");
  assert.equal(preview.productName, "Dioptas");
  assert.equal(releaseConfig.productName, "Dioptas");
  assert.equal(preview.version, "../package.json");
  assert.match(version, /^\d+\.\d+\.\d+/);
  assert.deepEqual(
    { ...releaseConfig.app.windows[0], title: preview.app.windows[0].title },
    preview.app.windows[0],
  );
  assert.equal(releaseConfig.bundle.createUpdaterArtifacts, false);
});

test("build environment prevents implicit Apple submission without mutating the caller", () => {
  const source = {
    APPLE_ID: "test",
    APPLE_PASSWORD: "test",
    APPLE_API_KEY: "test",
    APPLE_CERTIFICATE: "test",
    PATH: "/test",
  };
  const env = buildEnvironment(source, "certificate-hash");
  assert.equal(env.APPLE_ID, undefined);
  assert.equal(env.APPLE_PASSWORD, undefined);
  assert.equal(env.APPLE_API_KEY, undefined);
  assert.equal(env.APPLE_CERTIFICATE, undefined);
  assert.equal(env.APPLE_SIGNING_IDENTITY, "certificate-hash");
  assert.equal(env.PATH, source.PATH);
  assert.equal(source.APPLE_PASSWORD, "test");
});

test("release inspection rejects ad-hoc, wrong-team, untimestamped and unhardened binaries", () => {
  const details =
    "Authority=Developer ID Application: Test (ABCDEFGHIJ)\nTeamIdentifier=ABCDEFGHIJ\nCodeDirectory v=20500 flags=0x10000(runtime) hashes=2\nTimestamp=Nov 11, 2026\n";
  const valid = signatureDetails(details);
  requireDeveloperId(valid, "ABCDEFGHIJ");
  for (const invalid of [
    signatureDetails("Signature=adhoc\nTeamIdentifier=not set\n"),
    { ...valid, teamIdentifier: "KLMNOPQRST" },
    { ...valid, hardenedRuntime: false },
    { ...valid, timestamped: false },
  ])
    assert.throws(() => requireDeveloperId(invalid, "ABCDEFGHIJ"));
});

function tomlSectionVersion(relativePath, section) {
  const text = readFileSync(new URL(relativePath, import.meta.url), "utf8");
  const header = new RegExp(`^\\[${section}\\]\\r?$`, "m");
  const start = text.search(header);
  assert(start >= 0, `Missing [${section}] in ${relativePath}`);
  const after = text.slice(start).replace(header, "");
  const next = after.search(/^\[/m);
  const body = next >= 0 ? after.slice(0, next) : after;
  const match = body.match(/^version\s*=\s*"([^"]+)"\s*$/m);
  assert(match, `Missing version in [${section}] of ${relativePath}`);
  return match[1];
}

function semverToPep440(semver) {
  const match = semver.match(/^(\d+\.\d+\.\d+)(?:-(alpha|beta|rc)\.(\d+))?$/);
  assert(match, `Unsupported semver for PEP 440 mapping: ${semver}`);
  const [, base, pre, num] = match;
  if (!pre) return base;
  const tag = { alpha: "a", beta: "b", rc: "rc" }[pre];
  return `${base}${tag}${num}`;
}

test("all release manifests stay aligned with package.json version", () => {
  assert.equal(
    tomlSectionVersion("../src-tauri/Cargo.toml", "package"),
    version,
  );
  assert.equal(
    tomlSectionVersion("../web-server/Cargo.toml", "package"),
    version,
  );
  assert.equal(
    tomlSectionVersion("../jupyter/pyproject.toml", "project"),
    semverToPep440(version),
  );
  const baseVersion = version.split("-")[0];
  assert.equal(releaseConfig.bundle.macOS.bundleVersion, baseVersion);
});
