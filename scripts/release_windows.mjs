// Produces installer candidates only; no releases, tags or publishing.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFile,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  writeFile,
} from "node:fs/promises";
import path from "node:path";
import { parseArgs } from "node:util";
import { desktop, version, releaseConfig } from "./release_config.mjs";
import { upgradeFixtureVersion } from "./release_version.mjs";
import {
  peMachine,
  signPathSigningMode,
  windowsSigning,
} from "./windows_release_config.mjs";

assert.equal(process.platform, "win32", "Build Windows installers on Windows");
const { values } = parseArgs({
  options: {
    unsigned: { type: "boolean" },
    "test-upgrade": { type: "boolean" },
    "prepare-binaries": { type: "boolean" },
    "bundle-signed-binaries": { type: "string" },
    "finalize-signed-installer": { type: "string" },
    "stage-dir": { type: "string" },
    "signing-policy": { type: "string" },
  },
});
const capture = (command, args) =>
  execFileSync(command, args, { cwd: desktop, encoding: "utf8" }).trim();
const target = capture("rustc", ["-vV"]).match(/^host: (.+)$/m)?.[1];
assert.equal(target, "x86_64-pc-windows-msvc", "Use a native x64 MSVC runner");
const root = path.join(desktop, "artifacts/native-windows");
const sourceRevision = capture("git", ["rev-parse", "HEAD"]);
const sourceDirty = !!capture("git", ["status", "--porcelain"]);
const metadata = JSON.parse(
  capture("cargo", [
    "metadata",
    "--locked",
    "--no-deps",
    "--format-version",
    "1",
    "--manifest-path",
    "src-tauri/Cargo.toml",
  ]),
);
const hostExe = path.join(
  metadata.target_directory,
  "release/dioptas-desktop.exe",
);
const processorExe = path.join(
  desktop,
  `src-tauri/binaries/dioptas-processor-${target}.exe`,
);
const sha256File = async (filePath) =>
  createHash("sha256").update(await readFile(filePath)).digest("hex");
const assertX64Pe = async (filePath) => {
  assert.equal(
    peMachine(await readFile(filePath)),
    0x8664,
    `Expected x64 PE executable: ${filePath}`,
  );
};
async function findSingleInstaller(directory, candidateVersion) {
  const candidates = (await readdir(directory)).filter(
    (f) => f.endsWith("-setup.exe") && f.includes(`_${candidateVersion}_`),
  );
  assert.equal(
    candidates.length,
    1,
    `Expected one ${candidateVersion} NSIS installer in ${directory}`,
  );
  return candidates[0];
}
async function run(args) {
  await new Promise((resolve, reject) => {
    const child = spawn(
      process.execPath,
      ["node_modules/@tauri-apps/cli/tauri.js", ...args],
      { cwd: desktop, stdio: "inherit" },
    );
    child.on("error", reject);
    child.on("close", (code) =>
      code === 0 ? resolve() : reject(Error(`Tauri build failed (${code})`)),
    );
  });
}
async function writeReleaseReport(builds, signingMode, signingPolicy) {
  await mkdir(root, { recursive: true });
  const output = await mkdtemp(path.join(root, `${version}-x64-`));
  const finalizedBuilds = [];
  for (const build of builds) {
    const file = path.join(output, path.basename(build.installer));
    await copyFile(build.installer, file);
    finalizedBuilds.push({
      version: build.version,
      installer: file,
      sha256: await sha256File(file),
    });
  }
  const report = {
    version,
    identifier: releaseConfig.identifier,
    productName: releaseConfig.productName,
    target,
    sourceRevision,
    sourceDirty,
    signing: signingMode,
    signingPolicy: signingPolicy || null,
    signerThumbprint:
      signingMode === "unsigned-test"
        ? null
        : process.env.DIOPTAS_WINDOWS_SIGNER_THUMBPRINT || null,
    offlineWebView2: true,
    bundledVCRuntime: true,
    published: false,
    builds: finalizedBuilds,
    output,
  };
  await writeFile(
    path.join(output, "build.json"),
    JSON.stringify(report, null, 2) + "\n",
  );
  await writeFile(
    path.join(output, "SHA256SUMS"),
    finalizedBuilds
      .map((b) => `${b.sha256}  ${path.basename(b.installer)}`)
      .join("\n") + "\n",
  );
  await writeFile(
    path.join(root, "latest.json"),
    JSON.stringify(report, null, 2) + "\n",
  );
  console.log(`Built ${report.signing} installer candidates: ${output}`);
}

const unsignedOverride = windowsSigning(true, {});

if (values["prepare-binaries"]) {
  const stageDir = values["stage-dir"];
  assert(stageDir, "Pass --stage-dir with --prepare-binaries");
  await run([
    "build",
    "--ci",
    "--config",
    "src-tauri/tauri.release.conf.json",
    "--config",
    "src-tauri/tauri.windows-release.conf.json",
    "--config",
    JSON.stringify({ version, bundle: { windows: unsignedOverride } }),
    "--no-bundle",
    "--",
    "--locked",
  ]);
  await assertX64Pe(hostExe);
  await assertX64Pe(processorExe);
  await mkdir(stageDir, { recursive: true });
  await copyFile(hostExe, path.join(stageDir, "dioptas-desktop.exe"));
  await copyFile(processorExe, path.join(stageDir, "dioptas-processor.exe"));
  console.log(`Staged unsigned Windows executables in ${stageDir}`);
  process.exit(0);
}

if (values["bundle-signed-binaries"]) {
  const signedDir = values["bundle-signed-binaries"];
  const stageDir = values["stage-dir"];
  assert(stageDir, "Pass --stage-dir with --bundle-signed-binaries");
  const signedHost = path.join(signedDir, "dioptas-desktop.exe");
  const signedProcessor = path.join(signedDir, "dioptas-processor.exe");
  await assertX64Pe(signedHost);
  await assertX64Pe(signedProcessor);
  const expectedHostHash = await sha256File(signedHost);
  const expectedProcessorHash = await sha256File(signedProcessor);
  await copyFile(signedHost, hostExe);
  await copyFile(signedProcessor, processorExe);
  await run([
    "bundle",
    "--ci",
    "--config",
    "src-tauri/tauri.release.conf.json",
    "--config",
    "src-tauri/tauri.windows-release.conf.json",
    "--config",
    JSON.stringify({ version, bundle: { windows: unsignedOverride } }),
    "--bundles",
    "nsis",
    "--no-sign",
    "--no-binary-patching",
  ]);
  assert.equal(
    await sha256File(hostExe),
    expectedHostHash,
    "Tauri bundle modified the signed dioptas-desktop.exe",
  );
  assert.equal(
    await sha256File(processorExe),
    expectedProcessorHash,
    "Tauri bundle modified the signed dioptas-processor.exe",
  );
  const nsisDir = path.join(metadata.target_directory, "release/bundle/nsis");
  const installerName = await findSingleInstaller(nsisDir, version);
  await mkdir(stageDir, { recursive: true });
  await copyFile(
    path.join(nsisDir, installerName),
    path.join(stageDir, installerName),
  );
  console.log(
    `Staged unsigned NSIS installer with signed binaries in ${stageDir}`,
  );
  process.exit(0);
}

if (values["finalize-signed-installer"]) {
  const signedDir = values["finalize-signed-installer"];
  const policy = values["signing-policy"];
  assert(policy, "Pass --signing-policy with --finalize-signed-installer");
  const signingMode = signPathSigningMode(policy);
  assert.notEqual(
    signingMode,
    "unsigned-test",
    "Use --unsigned instead of --finalize-signed-installer for unsigned builds",
  );
  const installerName = await findSingleInstaller(signedDir, version);
  const signedInstaller = path.join(signedDir, installerName);
  await writeReleaseReport(
    [{ version, installer: signedInstaller }],
    signingMode,
    policy,
  );
  process.exit(0);
}

const signing = windowsSigning(!!values.unsigned, process.env);
const builds = [];
const versions = [version];
if (values["test-upgrade"]) {
  versions.push(upgradeFixtureVersion(version));
}
for (const candidateVersion of versions) {
  await run([
    "build",
    "--ci",
    "--config",
    "src-tauri/tauri.release.conf.json",
    "--config",
    "src-tauri/tauri.windows-release.conf.json",
    "--config",
    JSON.stringify({ version: candidateVersion, bundle: { windows: signing } }),
    "--bundles",
    "nsis",
    ...(values.unsigned ? ["--no-sign"] : []),
    "--",
    "--locked",
  ]);
  const directory = path.join(metadata.target_directory, "release/bundle/nsis");
  const installerName = await findSingleInstaller(directory, candidateVersion);
  builds.push({
    version: candidateVersion,
    installer: path.join(directory, installerName),
  });
}
await writeReleaseReport(
  builds,
  values.unsigned ? "unsigned-test" : "authenticode",
  values.unsigned ? "unsigned" : null,
);
