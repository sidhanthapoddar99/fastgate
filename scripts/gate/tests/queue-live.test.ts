import { afterAll, beforeAll, expect, test } from "bun:test";
import { chmod, copyFile, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fixtureCheckout, fixtureEnv } from "./fixture-env";

const root = resolve(import.meta.dir, "../../..");
const ctl = join(root, "ctl");
const OLD_PIN_NAME = "fast-gate";
const LEGACY_PROJECT_FILE = "fast-gate.toml";
const key = process.env.FG_GATE_TEST_PIN;
const staged = process.env.FG_GATE_TEST_BINARY;
const live = key && staged ? test : test.skip;
let home = "";
let state = "";
let binary = "";

beforeAll(async () => {
  if (!key || !staged) return;
  if (!/^[0-9]+\.[0-9]+\.[0-9]+-[0-9a-f]{40}$/.test(key) || !staged.endsWith(`/${key}/binary`)) {
    throw new Error("give the installed pin key and binary");
  }
  await mkdir(join(root, "logs"), { recursive: true });
  home = await mkdtemp(join(root, "logs", "gate-live-"));
  state = join(home, ".local", "state", "fast-gate-dev");
  const pin = join(state, "pins", key);
  const tools = join(home, "bin");
  await mkdir(pin, { recursive: true, mode: 0o700 });
  await mkdir(tools, { mode: 0o700 });
  binary = join(pin, "binary");
  await copyFile(staged, binary);
  await chmod(binary, 0o500);
  await copyFile(join(dirname(staged), "source"), join(pin, "source"));
  await chmod(join(pin, "source"), 0o600);
  await writeFile(join(tools, "getent"), [
    "#!/bin/bash",
    'if [[ $* == "passwd $EUID" ]]; then',
    '  printf "fixture:x:%s:%s::%s:/bin/bash\\n" "$EUID" "$(id -g)" "$FG_GATE_FIXTURE_HOME"',
    "else",
    '  exec /usr/bin/getent "$@"',
    "fi",
    "",
  ].join("\n"), { mode: 0o500 });
});

afterAll(async () => {
  if (!home) return;
  const pending = await readdir(join(state, "pending")).catch(() => []);
  if (pending.length > 0) throw new Error(`fixture still has unsettled evidence at ${state}`);
  await rm(home, { recursive: true, force: true });
});

function launch(argv: string[], cwd = root) {
  const job = Bun.spawn(argv, {
    cwd,
    env: {
      ...fixtureEnv(),
      PATH: `${join(home, "bin")}:${process.env.PATH}`,
      FG_GATE_FIXTURE_HOME: home,
      MISE_TRUSTED_CONFIG_PATHS: cwd === join(home, "checkout") ? cwd : process.env.MISE_TRUSTED_CONFIG_PATHS,
      GATE_LOCK_FILE: join(home, "ctl-gate.lock"),
      WORKTREE_ONLY: "0",
      TEST_MEMORY: "256M",
      TEST_BUILD_JOBS: "1",
      CARGO_BUILD_JOBS: "1",
      RUST_TEST_THREADS: "1",
    },
    stdout: "pipe",
    stderr: "pipe",
  });
  return Promise.all([
    job.exited,
    new Response(job.stdout).text(),
    new Response(job.stderr).text(),
  ]).then(([code, out, err]) => ({ code, out, err }));
}

function trial(worktree: string, ...argv: string[]) {
  return launch([ctl, "gate-queue", "trial", key!, "1", "256", "--in", worktree, "--", ...argv]);
}

async function waitFor<T>(read: () => Promise<T | undefined>, what: string): Promise<T> {
  const deadline = performance.now() + 15_000;
  while (performance.now() < deadline) {
    const value = await read();
    if (value !== undefined) return value;
    await Bun.sleep(40);
  }
  throw new Error(`timed out waiting for ${what}`);
}

async function marker(path: string) {
  return await readFile(path, "utf8").catch(() => undefined);
}

live("nested CTL uses the exact same lease and keeps the payload's verdict", async () => {
  const result = await trial(
    root, "bash", "-ec",
    'printf "outer %s\\n" "$FASTGATE_LEASE"; "$1" gate-queue run -- bash -c \'printf "inner %s\\n" "$FASTGATE_LEASE"; exit 3\'',
    "fixture", ctl,
  );
  expect(result.code).toBe(3);
  expect(result.out).toMatch(/outer (ctl-\w+)\ninner \1\n/);
  expect(result.err.match(/gate queue receipt:/g)).toHaveLength(1);
});

live("the legacy lid preserves literal arguments and a red payload verdict", async () => {
  const literal = 'value=${unset_worker_key:-ready}';
  const result = await launch([
    "bash", "-ec",
    'source scripts/common/_lib.sh; source scripts/common/_test-settings.sh; ' +
    'source scripts/gate/_lock.sh; gate_lid_reexec -c \'printf "%s\\n" "$1"; exit 1\' fixture "$1"',
    "fixture", literal,
  ]);
  expect(result.code).toBe(1);
  expect(result.out).toBe(literal + "\n");
  expect(result.err).toContain("memory lid");
});

live("the Cargo test boundary drops lease identity inside the same scope", async () => {
  const fixture = await mkdtemp(join(root, "logs", "gate-test-env-"));
  try {
    await writeFile(join(fixture, "cargo"), [
      "#!/bin/bash -eu",
      '[[ $1 == test && $# == 1 ]]',
      '[[ ! -v FASTGATE_LEASE && ! -v FASTGATE_LEASE_THREADS && ! -v FASTGATE_LEASE_MEMORY ]]',
      '[[ ! -v FASTGATE_LEASE_SLOTS && ! -v FG_CTL_QUEUE_SESSION ]]',
      '[[ $CARGO_BUILD_JOBS == 1 && $RUST_TEST_THREADS == 1 ]]',
      'cat /proc/self/cgroup',
      "",
    ].join("\n"), { mode: 0o700 });
    const result = await trial(
      root, "bash", "-ec",
      'source scripts/gate/_queue.sh; FG_GATE_ROUTE=queued; export PATH="$1:$PATH"; ' +
      '[[ -n $FASTGATE_LEASE && -n $FG_CTL_QUEUE_SESSION ]]; ' +
      'cat /proc/self/cgroup; fg_gate_rust_test fastgate',
      "fixture", fixture,
    );
    expect(result, result.out + result.err).toHaveProperty("code", 0);
    expect(result.out).toMatch(/^(0::.*\.scope)\n\1\n$/);
  } finally {
    await rm(fixture, { recursive: true, force: true });
  }
});

live("the guard refuses the payload without exact scope evidence", async () => {
  const fixture = await mkdtemp(join(root, "logs", "gate-scope-test-"));
  try {
    const guarded = await launch([
      "bash", "scripts/gate/queue-enter.sh", fixture, root,
      "268435456", "1", "1", "1", "--", "touch", join(fixture, "started"),
    ]);
    expect(guarded.code).toBe(3);
    expect(guarded.err).toContain("did not place the worker in its exact capped, no-swap scope");
    expect(await marker(join(fixture, "scope-refused"))).toBe("");
    expect(await marker(join(fixture, "started"))).toBeUndefined();
  } finally {
    await rm(fixture, { recursive: true, force: true });
  }
});

async function git(cwd: string, ...args: string[]) {
  const result = await launch(["git", "-c", "core.hooksPath=/dev/null", ...args], cwd);
  if (result.code !== 0) throw new Error(result.out + result.err);
}

async function runOverlap(cpu: number, memory: number, bothFit: boolean) {
  const fixture = await mkdtemp(join(root, "logs", "gate-overlap-"));
  const a = join(fixture, "first");
  const b = join(fixture, "second");
  const release = join(fixture, "release");
  const readyA = join(fixture, "ready-first");
  const readyB = join(fixture, "ready-second");
  const jobs: ReturnType<typeof trial>[] = [];
  try {
    await mkdir(a);
    await git(a, "init", "-q", "-b", "main");
    const version = await launch([binary, "--version"], a);
    expect(version.code, version.err).toBe(0);
    const projectFile = version.out.startsWith(`${OLD_PIN_NAME} `) ? LEGACY_PROJECT_FILE : "fastgate.toml";
    await writeFile(join(a, projectFile), `[share]\ncpu = "${cpu}"\nmemory = "${memory}MiB"\n`);
    await git(a, "add", "--", projectFile);
    await git(a, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture");
    await git(a, "worktree", "add", "--detach", b);
    const hold = (cwd: string, ready: string) => trial(
      cwd, "timeout", "30s", "bash", "-ec",
      'printf "%s\\n" "$FASTGATE_LEASE" > "$1"; until test -e "$2"; do sleep .05; done',
      "fixture", ready, release,
    );
    jobs.push(hold(a, readyA));
    const first = await waitFor(() => marker(readyA), "the first worker");
    jobs.push(hold(b, readyB));
    if (bothFit) {
      const second = await waitFor(() => marker(readyB), "the peer while the first is held");
      expect(first).not.toBe(second);
    } else {
      const row = await waitFor(async () => {
        const snapshot = await launch([binary, "queue", "--json"], a);
        if (snapshot.code !== 0) throw new Error(snapshot.err + snapshot.out);
        return JSON.parse(snapshot.out).queue.waiting.find(
          (entry: { worktree: string }) => entry.worktree === b,
        );
      }, "the peer's waiting ticket");
      expect(row.run).not.toBe(first.trim());
      expect(await marker(readyB)).toBeUndefined();
    }
    await writeFile(release, "");
    const results = await Promise.all(jobs);
    for (const result of results) expect(result, result.out + result.err).toHaveProperty("code", 0);
    expect(await marker(readyB)).toMatch(/^ctl-/);
  } finally {
    await writeFile(release, "");
    await Promise.all(jobs);
    await rm(fixture, { recursive: true, force: true });
  }
}

live("two checkouts hold distinct grants when both fit", () => runOverlap(2, 512, true), 65_000);
live("a CPU-tight peer waits for retirement", () => runOverlap(1, 512, false), 65_000);
live("a RAM-tight peer waits for retirement", () => runOverlap(2, 256, false), 65_000);

live("an unavailable pin starts no payload", async () => {
  const missing = `0.0.0-${"0".repeat(40)}`;
  const result = await launch([
    ctl, "gate-queue", "trial", missing, "1", "256", "--",
    "printf", "unexpected-payload",
  ]);
  expect(result.code).toBe(3);
  expect(result.err).toContain("trial pin or resource profile is invalid");
  expect(result.out).toBe("");
});

live("the live queue fences legacy and exact cancellation retires the job", async () => {
  const fixture = await mkdtemp(join(root, "logs", "gate-cancel-"));
  const ready = join(fixture, "ready");
  const release = join(fixture, "release");
  const job = trial(
    root, "timeout", "30s", "bash", "-ec",
    'printf "%s\\n" "$FASTGATE_LEASE" > "$1"; until test -e "$2"; do sleep .05; done',
    "fixture", ready, release,
  );
  try {
    const id = (await waitFor(() => marker(ready), "the cancellable payload")).trim();
    for (const lock of [
      join(state, "mode.lock"), join(home, ".cache", "fast-gate-agent", "full-suite.lock"), join(home, "ctl-gate.lock"),
    ]) {
      const exclusive = await launch(["flock", "-n", "-x", lock, "true"]);
      expect(exclusive.code, lock).toBe(1);
    }
    const cancel = await launch([binary, "queue", "cancel", id, "--json"]);
    expect(cancel.code).toBe(0);
    expect(JSON.parse(cancel.out).cancel[0].run).toBe(id);
    const ended = await job;
    expect(ended.code).toBe(3);
    const receipt = JSON.parse(await readFile(join(state, "receipts", id, "exec.json"), "utf8"));
    expect(receipt.exec.ended).toBe("cancelled");
    expect(receipt.exec.left).toBe(0);
  } finally {
    await writeFile(release, "");
    await job;
    await rm(fixture, { recursive: true, force: true });
  }
}, 45_000);

live("a staged pin serves an ordinary CTL test rung while active, then deactivates", async () => {
  const checkout = await fixtureCheckout(root, join(home, "checkout"));
  const entry = join(checkout, "ctl");
  const worker = join(checkout, "scripts", "test", "gate-queue.sh");
  const contents = await readFile(worker, "utf8");
  if (!contents.includes("\nexec bun ")) throw new Error("could not find the fixture's test entry");
  await writeFile(worker, contents.replace("\nexec bun ", [
    "",
    ': > "$FG_GATE_FIXTURE_HOME/active-ready"',
    'while [[ ! -e $FG_GATE_FIXTURE_HOME/active-release ]]; do sleep .05; done',
    "exec bun ",
  ].join("\n")));
  const active = await launch([entry, "gate-queue", "activate", key!, "1", "256"], checkout);
  expect(active.code, active.err).toBe(0);
  const job = launch([entry, "test", "gate-queue"], checkout);
  let drain: ReturnType<typeof launch> | undefined;
  let run = "";
  try {
    await waitFor(() => marker(join(home, "active-ready")), "the active CTL test worker");
    drain = launch([entry, "gate-queue", "deactivate"], checkout);
    await waitFor(() => marker(join(state, "draining")), "the deactivation record");
    const refused = await trial(checkout, "false");
    expect(refused.code, refused.err).toBe(3);
    expect(refused.err).toContain("deactivation is draining");
    await writeFile(join(home, "active-release"), "");
    const result = await job;
    expect(result.code, result.out + result.err).toBe(0);
    expect(result.out).toContain("queued output arrives before exit");
    expect(result.out).toContain("tests passed");
    const receipts = [...result.err.matchAll(/^· gate queue receipt: (.+)$/gm)];
    expect(receipts).toHaveLength(1);
    expect(dirname(dirname(receipts[0][1]))).toBe(join(state, "receipts"));
    const receipt = JSON.parse(await readFile(receipts[0][1], "utf8"));
    expect(result.err).toContain(`gate queue log: ${receipt.exec.output}\n`);
    expect(receipt.exec).toMatchObject({
      target: "test", ended: "exited", exit_code: 0, left: 0, threads: 1, memory: 268435456,
    });
    run = receipt.exec.run;
  } finally {
    await writeFile(join(home, "active-release"), "");
    await job;
    const legacy = await (drain ?? launch([entry, "gate-queue", "deactivate"], checkout));
    expect(legacy.code, legacy.err).toBe(0);
    const status = await launch([entry, "gate-queue", "status"], checkout);
    expect(status.out.trim()).toBe("legacy is the default");
  }
  console.log(`Active test ${run} exited 0 with zero processes left, then the fixture deactivated.`);
}, 65_000);
