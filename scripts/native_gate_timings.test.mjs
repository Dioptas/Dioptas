// Exercises the native gate's timing report and step sequence without Rust:
// the gate runs from a scratch copy with fake cargo/npm executables on PATH.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, it } from "node:test";
import {
  backendOptLevel,
  coverageRequested,
  gateSwitch,
  markdownSummary,
  runPool,
  shardTasks,
  slowestFirst,
  textSummary,
  timingReport,
  uiBrowserMode,
  uiJobs,
  uiShard,
  uiSuiteMode,
} from "./native_gate_timings.mjs";

const scripts = path.dirname(fileURLToPath(import.meta.url));
const step = (name, s, status = "passed") => ({
  name,
  command: `cargo ${name}`,
  seconds: s,
  status,
});

describe("timing report", () => {
  const report = timingReport({
    steps: [step("fmt", 0.25), step("tests", 300.04), step("clippy", 100)],
    status: "passed",
    flags: ["--processor"],
    totalSeconds: 400.5,
    platform: "linux",
    arch: "x64",
  });

  it("records totals, platform and flags", () => {
    assert.equal(report.status, "passed");
    assert.equal(report.platform, "linux");
    assert.deepEqual(report.flags, ["--processor"]);
    assert.equal(report.coverage, false);
    assert.equal(report.totalSeconds, 400.5);
    assert.equal(report.stepSeconds, 400.29);
    assert.deepEqual(
      report.steps.map((s) => s.name),
      ["fmt", "tests", "clippy"],
    );
  });

  it("sorts slowest first and keeps execution order for ties", () => {
    assert.deepEqual(
      slowestFirst([step("a", 1), step("b", 2), step("c", 1)]).map(
        (s) => s.name,
      ),
      ["b", "a", "c"],
    );
  });

  it("prints an aligned text table", () => {
    const lines = textSummary(report).split("\n");
    assert.match(lines[0], /--processor; linux x64; passed; total 400\.5 s/);
    assert.deepEqual(
      lines.slice(1).map((l) => l.trim().split(/\s+/).at(-1)),
      ["tests", "clippy", "fmt"],
    );
    assert.match(lines[1], /^ {2}300\.0 s {2}74\.9% {2}passed {2}tests$/);
    assert.equal(new Set(lines.slice(1).map((l) => l.indexOf(" s "))).size, 1);
  });

  it("writes a Markdown table safe for pipes in commands", () => {
    const md = markdownSummary(
      timingReport({
        steps: [{ ...step("x", 1, "failed"), command: "a | b <c>" }],
        status: "failed",
        flags: ["--host"],
        totalSeconds: 0,
      }),
    );
    assert.match(md, /^### Native gate timings: --host; .*; failed; total/);
    assert.match(
      md,
      /\| x \| 1\.0 \| - \| failed \| <code>a \\\| b &lt;c><\/code> \|/,
    );
    assert.ok(md.endsWith("\n\n"));
  });

  it("accepts only 0 or 1 for the coverage opt-in", () => {
    assert.equal(coverageRequested(undefined), false);
    assert.equal(coverageRequested(""), false);
    assert.equal(coverageRequested("0"), false);
    assert.equal(coverageRequested("1"), true);
    assert.throws(() => coverageRequested("yes"), /must be 0 or 1/);
  });

  it("keeps a switch's default unless it is set to 0 or 1", () => {
    assert.equal(gateSwitch("X", undefined, true), true);
    assert.equal(gateSwitch("X", "", true), true);
    assert.equal(gateSwitch("X", "0", true), false);
    assert.equal(gateSwitch("X", "1", false), true);
    assert.throws(() => gateSwitch("X", "off", true), /X must be 0 or 1/);
  });

  it("validates the UI browser mode", () => {
    assert.equal(uiBrowserMode(undefined), "all");
    assert.equal(uiBrowserMode(""), "all");
    assert.equal(uiBrowserMode("all"), "all");
    assert.equal(uiBrowserMode("chromium"), "chromium");
    assert.equal(uiBrowserMode("webkit-subset"), "webkit-subset");
    assert.throws(
      () => uiBrowserMode("firefox"),
      /all, chromium or webkit-subset/,
    );
  });

  it("validates the UI suite mode", () => {
    assert.equal(uiSuiteMode(undefined), "full");
    assert.equal(uiSuiteMode(""), "full");
    assert.equal(uiSuiteMode("full"), "full");
    assert.equal(uiSuiteMode("pr"), "pr");
    assert.throws(() => uiSuiteMode("minimal"), /must be full or pr/);
  });

  it("validates the backend opt-level override", () => {
    assert.equal(backendOptLevel(undefined), undefined);
    assert.equal(backendOptLevel(""), undefined);
    for (const level of ["0", "1", "2", "3"])
      assert.equal(backendOptLevel(level), level);
    for (const bad of ["4", "s", "-1", "fast"])
      assert.throws(() => backendOptLevel(bad), /must be 0, 1, 2 or 3/);
  });

  it("runs UI checks side by side only on machines with many cores", () => {
    assert.equal(uiJobs(undefined, 14), 7);
    assert.equal(uiJobs(undefined, 8), 4);
    assert.equal(uiJobs(undefined, 4), 1);
    assert.equal(uiJobs("", 3), 1);
    assert.equal(uiJobs("1", 14), 1);
    assert.equal(uiJobs("8", 2), 8);
    for (const value of ["0", "-1", "2.5", "many"])
      assert.throws(() => uiJobs(value, 4), /positive integer/);
  });
});

describe("UI shards", () => {
  it("reads a shard and rejects anything unclear", () => {
    assert.equal(uiShard(undefined), undefined);
    assert.equal(uiShard(""), undefined);
    assert.deepEqual(uiShard("2/3"), { index: 2, count: 3 });
    for (const value of ["0/3", "4/3", "2", "2/0", "a/b", "1/3/5"])
      assert.throws(() => uiShard(value), /must look like 2\/3/);
  });

  const tasks = [
    ["a", 100],
    ["b", 10],
    ["c", 60],
    ["d", 50],
    ["e", 40],
    ["f", 5],
  ].map(([name]) => ({ name }));
  const seconds = { a: 100, b: 10, c: 60, d: 50, e: 40, f: 5 };
  const names = (index, count, head) =>
    shardTasks(tasks, { index, count }, seconds, head).map((t) => t.name);

  it("deals every task to exactly one shard, in list order", () => {
    assert.equal(shardTasks(tasks, undefined), tasks);
    const shares = [1, 2, 3].map((index) => names(index, 3));
    assert.deepEqual(shares.flat().sort(), ["a", "b", "c", "d", "e", "f"]);
    for (const share of shares) assert.deepEqual(share, [...share].sort());
  });

  it("gives the shards about equal estimated time", () => {
    // Longest first to the lightest shard: a | c, b, f | d, e.
    assert.deepEqual(names(1, 3), ["a"]);
    assert.deepEqual(names(2, 3), ["b", "c", "f"]);
    assert.deepEqual(names(3, 3), ["d", "e"]);
  });

  it("counts what the first shard carries besides its tasks", () => {
    assert.deepEqual(names(1, 2, 0), ["a", "e"]);
    assert.deepEqual(names(1, 2, 200), ["e"]);
    assert.deepEqual(names(1, 2, 1000), []);
  });

  it("estimates an unknown task at 30 seconds", () => {
    const unknown = [{ name: "x" }, { name: "y" }, { name: "z" }];
    assert.deepEqual(
      shardTasks(unknown, { index: 1, count: 2 }, { x: 50 }).map((t) => t.name),
      ["x"],
    );
  });
});

describe("check pool", () => {
  // Tasks finish only when released, so overlaps are observable.
  function harness() {
    const running = new Set();
    const order = [];
    let most = 0;
    const overlaps = [];
    const release = new Map();
    return {
      order,
      overlaps,
      release,
      most: () => most,
      start(task) {
        order.push(task.name);
        for (const other of running) overlaps.push([other, task.name]);
        running.add(task.name);
        most = Math.max(most, running.size);
        return new Promise((resolve, reject) =>
          release.set(task.name, (error) => {
            running.delete(task.name);
            if (error) reject(error);
            else resolve();
          }),
        );
      },
    };
  }
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  const task = (name, ...locks) => ({ name, locks });

  it("starts in list order and never exceeds the job count", async () => {
    const h = harness();
    const done = runPool(
      [task("a"), task("b"), task("c"), task("d")],
      2,
      h.start,
    );
    await settle();
    assert.deepEqual(h.order, ["a", "b"]);
    h.release.get("a")();
    await settle();
    assert.deepEqual(h.order, ["a", "b", "c"]);
    for (const name of ["b", "c"]) h.release.get(name)();
    await settle();
    h.release.get("d")();
    await done;
    assert.equal(h.most(), 2);
  });

  it("never overlaps tasks that share a lock", async () => {
    const h = harness();
    const done = runPool(
      [
        task("a", "vite"),
        task("b", "vite", "out"),
        task("c"),
        task("d", "out"),
      ],
      3,
      h.start,
    );
    await settle();
    // b waits for a's lock; c and d take the free slots.
    assert.deepEqual(h.order, ["a", "c", "d"]);
    h.release.get("a")();
    await settle();
    // b also needs d's lock.
    assert.deepEqual(h.order, ["a", "c", "d"]);
    h.release.get("d")();
    await settle();
    assert.deepEqual(h.order, ["a", "c", "d", "b"]);
    for (const name of ["c", "b"]) h.release.get(name)();
    await done;
    assert.ok(!h.overlaps.some(([x, y]) => x + y === "ab" || x + y === "db"));
  });

  it("starts nothing new after a failure and rejects with it", async () => {
    const h = harness();
    const done = runPool([task("a"), task("b"), task("c")], 2, h.start);
    await settle();
    h.release.get("a")(Error("a failed"));
    await settle();
    h.release.get("b")();
    await assert.rejects(done, /a failed/);
    assert.deepEqual(h.order, ["a", "b"]);
  });
});

// A scratch repository layout: scripts holds the real gate, its helper
// and trivial stand-ins for the two shared-boundary checks it runs first.
function scratchGate() {
  const root = realpathSync(mkdtempSync(path.join(tmpdir(), "native-gate-")));
  const own = path.join(root, "scripts");
  mkdirSync(own, { recursive: true });
  mkdirSync(path.join(root, "backend"));
  for (const file of [
    "check_native_desktop.mjs",
    "native_gate_timings.mjs",
    "ui_browsers.mjs",
  ])
    copyFileSync(path.join(scripts, file), path.join(own, file));
  for (const file of [
    "check_glib_backport.mjs",
    "generate_native_contracts.mjs",
  ])
    writeFileSync(path.join(own, file), "");
  // Every UI check is an empty stand-in; UI_FAIL names one that exits 1.
  const gate = readFileSync(
    path.join(scripts, "check_native_desktop.mjs"),
    "utf8",
  );
  const stub =
    `import { appendFileSync } from "node:fs";\n` +
    `const name = process.argv[1].split(/[\\\\/]/).at(-1);\n` +
    `if (process.env.UI_ENV_LOG) appendFileSync(process.env.UI_ENV_LOG, name + "|" + (process.env.DIOPTAS_GATE_UI_BROWSERS ?? "") + "|" + (process.env.DIOPTAS_PREBUILT_HARNESSES ?? "") + "\\n");\n` +
    `if (process.env.UI_FAIL === name) process.exit(1);\n`;
  for (const [, file] of gate.matchAll(/\["([a-z0-9_]+)"[\],]/g))
    writeFileSync(path.join(own, `${file}.mjs`), stub);
  for (const [, file] of gate.matchAll(/"scripts\/([a-z0-9_.]+\.mjs)"/g))
    writeFileSync(path.join(own, file), stub);
  writeFileSync(path.join(own, "functional_coverage.mjs"), "");
  writeFileSync(path.join(own, "build_test_harnesses.mjs"), "");
  writeFileSync(path.join(own, "metadata_products_smoke.mjs"), "");
  const bin = path.join(root, "bin");
  mkdirSync(bin);
  for (const tool of ["cargo", "npm"]) {
    const fake = path.join(bin, tool);
    // Log the call; fail when FAKE_FAIL occurs in the argument list.
    writeFileSync(
      fake,
      `#!/bin/sh\nprintf '%s|%s %s\\n' "$PWD" "${tool}" "$*" >> "$FAKE_LOG"\n` +
        `case " $* " in *"$FAKE_FAIL"*) [ -n "$FAKE_FAIL" ] && exit 3;; esac\nexit 0\n`,
    );
    chmodSync(fake, 0o755);
  }
  return {
    root,
    run(flags, env = {}) {
      const log = path.join(root, "calls.log");
      rmSync(log, { force: true });
      const uiEnvLog = path.join(root, "ui-env.log");
      rmSync(uiEnvLog, { force: true });
      const summary = path.join(root, "step-summary.md");
      rmSync(summary, { force: true });
      const artifacts = path.join(root, "artifacts");
      rmSync(artifacts, { recursive: true, force: true });
      const r = spawnSync(
        process.execPath,
        [path.join(own, "check_native_desktop.mjs"), ...flags],
        {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${bin}${path.delimiter}${process.env.PATH}`,
            FAKE_LOG: log,
            UI_ENV_LOG: uiEnvLog,
            FAKE_FAIL: "",
            GITHUB_STEP_SUMMARY: summary,
            DIOPTAS_GATE_COVERAGE: "",
            DIOPTAS_GATE_CORE_CLIPPY: "",
            DIOPTAS_GATE_CORE_TESTS: "",
            DIOPTAS_BACKEND_OPT_LEVEL: "",
            DIOPTAS_GATE_UI_JOBS: "",
            DIOPTAS_GATE_UI_SHARD: "",
            DIOPTAS_GATE_UI_BROWSERS: "",
            DIOPTAS_GATE_UI_SUITE: "",
            DIOPTAS_GATE_PREBUILT: "",
            DIOPTAS_GATE_UI_KEEP_GOING: "",
            ...env,
          },
        },
      );
      const read = (file) =>
        existsSync(file) ? readFileSync(file, "utf8") : "";
      const timings = read(path.join(artifacts, "ci-native/timings.json"));
      const uiEnv = Object.fromEntries(
        read(uiEnvLog)
          .split("\n")
          .filter(Boolean)
          .map((line) => {
            const [name, browsers, harnesses] = line.split("|");
            return [name, { browsers, harnesses }];
          }),
      );
      return {
        ...r,
        calls: read(log)
          .split("\n")
          .filter(Boolean)
          .map((line) => {
            const [cwd, command] = line.split("|");
            return `${path.relative(root, realpathSync(cwd)) || "."}: ${command}`;
          }),
        uiEnv,
        summary: read(summary),
        timings: timings && JSON.parse(timings),
        artifacts: path.join(artifacts, "ci-native"),
      };
    },
  };
}

const processorCalls = [
  ".: cargo fmt -p dioptas-backend -p dioptas-contract -p dioptas-web -- --check",
  ".: cargo clippy --locked --manifest-path contract/Cargo.toml --all-targets -- -D warnings",
  ".: cargo test --locked --manifest-path contract/Cargo.toml",
  ".: cargo clippy --locked --manifest-path web-server/Cargo.toml --all-targets -- -D warnings",
  ".: cargo test --locked --manifest-path web-server/Cargo.toml",
  ".: cargo clippy --locked --manifest-path backend/Cargo.toml --no-default-features --all-targets -- -D warnings",
  ".: cargo test --locked --manifest-path backend/Cargo.toml --no-default-features --lib",
  ".: cargo clippy --locked --manifest-path backend/Cargo.toml --all-features --all-targets -- -D warnings",
  ".: cargo test --locked --manifest-path backend/Cargo.toml --all-features",
  ".: cargo build --locked --manifest-path backend/Cargo.toml --all-features",
];
const processorSteps = [
  "glib-security-backport",
  "native-contract-generation",
  "rust-format",
  "contract-clippy",
  "contract-tests",
  "web-server-clippy",
  "web-server-tests",
  "rust-core-clippy",
  "rust-core-tests",
  "rust-clippy",
  "rust-tests",
  "rust-build",
];

describe(
  "native gate with fake tools",
  { skip: process.platform === "win32" && "uses POSIX shell stand-ins" },
  () => {
    const gate = scratchGate();
    process.on("exit", () =>
      rmSync(gate.root, { recursive: true, force: true }),
    );

    it("keeps the processor step order and reports every step", () => {
      const r = gate.run(["--processor"]);
      assert.equal(r.status, 0, r.stderr);
      assert.deepEqual(r.calls, processorCalls);
      assert.equal(r.timings.status, "passed");
      assert.deepEqual(r.timings.flags, ["--processor"]);
      assert.equal(r.timings.coverage, false);
      assert.equal(r.timings.platform, process.platform);
      assert.deepEqual(
        r.timings.steps.map((s) => s.name),
        processorSteps,
      );
      assert.ok(r.timings.steps.every((s) => s.status === "passed"));
      assert.ok(r.timings.steps.every((s) => s.seconds >= 0));
      assert.ok(r.timings.totalSeconds >= r.timings.stepSeconds);
      assert.match(r.stdout, /rust-tests: passed in \d+\.\d s/);
      assert.match(r.stdout, /Native gate timings \(--processor; .*; passed;/);
      assert.match(r.summary, /\| rust-build \| \d+\.\d \|/);
      assert.deepEqual(
        JSON.parse(
          readFileSync(
            path.join(r.artifacts, "timings-processor.json"),
            "utf8",
          ),
        ),
        r.timings,
      );
    });

    it("reports the steps so far and exits non-zero when a step fails", () => {
      const r = gate.run(["--processor"], { FAKE_FAIL: "clippy --locked" });
      assert.notEqual(r.status, 0);
      assert.equal(r.calls.length, 2);
      assert.equal(r.timings.status, "failed");
      assert.deepEqual(
        r.timings.steps.map((s) => [s.name, s.status, s.exitCode]),
        [
          ["glib-security-backport", "passed", 0],
          ["native-contract-generation", "passed", 0],
          ["rust-format", "passed", 0],
          ["contract-clippy", "failed", 3],
        ],
      );
      // The summary precedes the error that stops the gate.
      const summary = r.stdout.indexOf("Native gate timings");
      assert.ok(summary > 0);
      assert.match(r.stderr, /contract-clippy failed \(3\) after \d+\.\d s/);
      assert.equal(r.summary.match(/### Native gate timings/g).length, 1);
      assert.match(r.summary, /\| contract-clippy \| .* \| failed \|/);
    });

    it("skips only the no-features tests when they are switched off", () => {
      const r = gate.run(["--processor"], { DIOPTAS_GATE_CORE_TESTS: "0" });
      assert.equal(r.status, 0, r.stderr);
      assert.deepEqual(
        r.calls,
        processorCalls.filter(
          (c) => !c.includes("--no-default-features --lib"),
        ),
      );
      assert.deepEqual(
        r.timings.steps.map((s) => s.name),
        processorSteps.filter((s) => s !== "rust-core-tests"),
      );
    });

    it("downgrades no-features clippy to a library check and skips no-features tests when switched off", () => {
      const r = gate.run(["--processor"], {
        DIOPTAS_GATE_CORE_CLIPPY: "0",
        DIOPTAS_GATE_CORE_TESTS: "0",
      });
      assert.equal(r.status, 0, r.stderr);
      assert.deepEqual(
        r.calls,
        processorCalls
          .filter((c) => !c.includes("--no-default-features --lib"))
          .map((c) =>
            c.includes("--no-default-features --all-targets")
              ? ".: cargo check --locked --manifest-path backend/Cargo.toml --no-default-features --lib"
              : c,
          ),
      );
      assert.deepEqual(
        r.timings.steps.map((s) => s.name),
        processorSteps
          .filter((s) => s !== "rust-core-tests")
          .map((s) => (s === "rust-core-clippy" ? "rust-core-check" : s)),
      );
    });

    it("forwards DIOPTAS_BACKEND_OPT_LEVEL to backend test and build commands", () => {
      const r = gate.run(["--processor"], {
        DIOPTAS_GATE_CORE_CLIPPY: "0",
        DIOPTAS_BACKEND_OPT_LEVEL: "0",
      });
      assert.equal(r.status, 0, r.stderr);
      assert.ok(
        r.calls.includes(
          ".: cargo test --locked --manifest-path backend/Cargo.toml --no-default-features --lib --config profile.dev.package.dioptas-backend.opt-level=0",
        ),
      );
      assert.ok(
        r.calls.includes(
          ".: cargo test --locked --manifest-path backend/Cargo.toml --all-features --config profile.dev.package.dioptas-backend.opt-level=0",
        ),
      );
      assert.ok(
        r.calls.includes(
          ".: cargo build --locked --manifest-path backend/Cargo.toml --all-features --config profile.dev.package.dioptas-backend.opt-level=0",
        ),
      );
    });

    it("runs every UI check, side by side or one at a time", () => {
      for (const jobs of ["3", "1"]) {
        const r = gate.run(["--ui"], { DIOPTAS_GATE_UI_JOBS: jobs });
        assert.equal(r.status, 0, r.stderr);
        assert.match(r.stdout, new RegExp(`UI checks: 39, ${jobs} at a time`));
        const names = r.timings.steps.map((s) => s.name);
        assert.equal(new Set(names).size, names.length);
        for (const name of [
          "hook_refresh_smoke",
          "background_rate_smoke",
          "companion_windows_smoke",
          "batch_background_export",
          "image_change_webkit",
          "metadata-products",
          "native-transport",
        ])
          assert.ok(names.includes(name), name);
        assert.ok(r.timings.steps.every((s) => s.status === "passed"));
      }
    });

    it("leaves out the WebKit-only check when told to use Chromium only", () => {
      const r = gate.run(["--ui"], { DIOPTAS_GATE_UI_BROWSERS: "chromium" });
      assert.equal(r.status, 0, r.stderr);
      assert.match(r.stdout, /UI checks: 38, /);
      const names = r.timings.steps.map((s) => s.name);
      assert.ok(!names.includes("image_change_webkit"));
      assert.ok(names.includes("image_change_smoke"));
      assert.equal(r.uiEnv["ui_components.mjs"].browsers, "chromium");
      assert.equal(r.uiEnv["native_project_smoke.mjs"].browsers, "chromium");
      assert.equal(r.uiEnv["ui_components.mjs"].harnesses, "1");
    });

    it("keeps WebKit only on the engine-sensitive subset under webkit-subset", () => {
      const r = gate.run(["--ui"], {
        DIOPTAS_GATE_UI_BROWSERS: "webkit-subset",
      });
      assert.equal(r.status, 0, r.stderr);
      assert.match(r.stdout, /UI checks: 39, .*\(webkit-subset\)/);
      const names = r.timings.steps.map((s) => s.name);
      assert.ok(names.includes("image_change_webkit"));
      assert.equal(r.uiEnv["ui_components.mjs"].browsers, "");
      assert.equal(r.uiEnv["detector_window_smoke.mjs"].browsers, "");
      assert.equal(r.uiEnv["batch_surface_gpu_smoke.mjs"].browsers, "");
      assert.equal(r.uiEnv["native_project_smoke.mjs"].browsers, "chromium");
      assert.equal(
        r.uiEnv["phase_editor_workflow_smoke.mjs"].browsers,
        "chromium",
      );
    });

    it("runs only the core PR browser smoke tier under DIOPTAS_GATE_UI_SUITE=pr", () => {
      const r = gate.run(["--ui"], {
        DIOPTAS_GATE_UI_SUITE: "pr",
        DIOPTAS_GATE_UI_BROWSERS: "webkit-subset",
      });
      assert.equal(r.status, 0, r.stderr);
      assert.match(r.stdout, /UI checks: 18, .*\(pr, webkit-subset\)/);
      const names = r.timings.steps.map((s) => s.name);
      assert.ok(names.includes("ui_components"));
      assert.ok(names.includes("native_calibration_smoke"));
      assert.ok(names.includes("companion_windows_smoke"));
      assert.ok(names.includes("metadata-products"));
      assert.ok(names.includes("native-transport"));
      assert.ok(!names.includes("spottiness_smoke"));
      assert.ok(!names.includes("native_lacosmic_smoke"));
    });

    it("runs every UI check past a failure when told to keep going", () => {
      const r = gate.run(["--ui"], {
        UI_FAIL: "spottiness_smoke.mjs",
        DIOPTAS_GATE_UI_KEEP_GOING: "1",
      });
      assert.notEqual(r.status, 0);
      assert.match(r.stderr, /1 UI checks failed:\nspottiness_smoke failed/);
      const checks = r.timings.steps.filter((s) =>
        /_smoke|ui_components|_export|_webkit/.test(s.name),
      );
      assert.equal(checks.length, 39);
      assert.equal(checks.filter((s) => s.status === "passed").length, 38);
    });

    it("splits the UI checks over shards without losing or repeating one", () => {
      const whole = gate
        .run(["--ui"])
        .timings.steps.map((s) => s.name)
        .sort();
      const parts = ["1/3", "2/3", "3/3"].map((shard) => {
        const r = gate.run(["--ui"], { DIOPTAS_GATE_UI_SHARD: shard });
        assert.equal(r.status, 0, r.stderr);
        assert.match(r.stdout, new RegExp(`of 39 \\(shard ${shard}\\)`));
        return r.timings.steps.map((s) => s.name);
      });
      // Every shard checks the boundary and builds the processor, fixtures,
      // frontend and test harnesses when not prebuilt.
      const perShard = [
        "glib-security-backport",
        "native-contract-generation",
        "native-test-fixtures",
        "rust-build",
        "frontend-build",
        "test-harnesses",
      ];
      const once = parts.flatMap((names) =>
        names.filter((name) => !perShard.includes(name)),
      );
      assert.deepEqual([...once, ...perShard].sort(), whole);
      for (const name of [
        "frontend-unit",
        "metadata-products",
        "native-transport",
      ]) {
        assert.ok(parts[0].includes(name), name);
        assert.ok(!parts[1].includes(name) && !parts[2].includes(name), name);
      }
    });

    it("uses prebuilt binaries, frontend and harnesses instead of rebuilding, and insists on them", () => {
      const missing = gate.run(["--ui"], { DIOPTAS_GATE_PREBUILT: "1" });
      assert.notEqual(missing.status, 0);
      assert.match(missing.stderr, /dioptas-processor is missing/);
      for (const file of [
        "target/debug/dioptas-processor",
        "target/debug/examples/test_fixtures",
        "target/debug/examples/hdf5_master_fixture",
        "target/debug/examples/hdf5_source_fixture",
        "dist/index.html",
        "target/test-harnesses/scripts/batch_surface_harness.html",
        "target/test-harnesses/scripts/rendering_fixture.html",
        "target/test-harnesses/scripts/ui_fixture.html",
      ]) {
        const target = path.join(gate.root, file);
        mkdirSync(path.dirname(target), { recursive: true });
        writeFileSync(target, "");
      }
      const r = gate.run(["--ui"], { DIOPTAS_GATE_PREBUILT: "1" });
      assert.equal(r.status, 0, r.stderr);
      assert.ok(!r.calls.some((c) => c.includes("cargo")));
      assert.ok(!r.calls.some((c) => c.includes("npm run build")));
      assert.ok(
        !r.timings.steps.some(
          (s) =>
            s.name === "native-test-fixtures" ||
            s.name === "frontend-build" ||
            s.name === "test-harnesses",
        ),
      );
    });

    it("fails the UI gate when one check fails", () => {
      const r = gate.run(["--ui"], { UI_FAIL: "spottiness_smoke.mjs" });
      assert.notEqual(r.status, 0);
      assert.equal(r.timings.status, "failed");
      assert.deepEqual(
        r.timings.steps.filter((s) => s.status === "failed").map((s) => s.name),
        ["spottiness_smoke"],
      );
      assert.match(r.stderr, /spottiness_smoke failed \(1\)/);
      assert.ok(!r.timings.steps.some((s) => s.name === "native-transport"));
    });

    it("swaps only the all-features test step under the coverage opt-in", () => {
      const r = gate.run(["--processor"], { DIOPTAS_GATE_COVERAGE: "1" });
      assert.equal(r.status, 0, r.stderr);
      const tests = processorCalls.indexOf(
        ".: cargo test --locked --manifest-path backend/Cargo.toml --all-features",
      );
      assert.deepEqual(r.calls, [
        ...processorCalls.slice(0, tests),
        "backend: cargo llvm-cov --locked --all-features --lcov --output-path ../artifacts/coverage/lcov.info",
        "backend: cargo llvm-cov report --html --output-dir ../artifacts/coverage/html",
        ...processorCalls.slice(tests + 1),
      ]);
      assert.equal(r.timings.coverage, true);
      assert.deepEqual(
        r.timings.steps.map((s) => s.name),
        [
          ...processorSteps.slice(0, -1),
          "rust-coverage-html",
          processorSteps.at(-1),
        ],
      );
      assert.ok(existsSync(path.join(gate.root, "artifacts/coverage")));
    });

    it("ignores the coverage opt-in without --processor", () => {
      const r = gate.run(["--host"], { DIOPTAS_GATE_COVERAGE: "1" });
      assert.equal(r.status, 0, r.stderr);
      assert.equal(r.timings.coverage, false);
      assert.ok(!r.calls.some((c) => c.includes("llvm-cov")));
    });

    it("rejects an unclear coverage opt-in before running anything", () => {
      const r = gate.run(["--processor"], { DIOPTAS_GATE_COVERAGE: "true" });
      assert.notEqual(r.status, 0);
      assert.match(r.stderr, /DIOPTAS_GATE_COVERAGE must be 0 or 1/);
      assert.deepEqual(r.calls, []);
      assert.equal(r.timings, "");
    });

    it("times the host gate and npm steps too", () => {
      const r = gate.run(["--host"]);
      assert.equal(r.status, 0, r.stderr);
      assert.deepEqual(r.calls, [
        ".: cargo fmt -p dioptas-desktop -- --check",
        ".: npm run test:release-config",
        ".: npm run backend:prepare -- --debug",
        ".: npm run build",
        ".: cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings",
        ".: cargo test --locked --manifest-path src-tauri/Cargo.toml",
      ]);
      assert.equal(r.timings.steps.at(-1).name, "host-tests");
      assert.ok(existsSync(path.join(r.artifacts, "timings-host.json")));
    });
  },
);
