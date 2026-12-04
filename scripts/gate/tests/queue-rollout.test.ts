import { expect, test } from "bun:test";
import { access, appendFile, mkdir, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { activationFence, firstQueuedCommit, fixtureCheckout, fixtureGit } from "./fixture-env";
import { CHILD_HANG_LIMIT, TEST_HANG_LIMIT_MS, waitForMarker } from "./fixture-wait";
import { idle, key, outcome, root, spawn, tryTrial, withFixture, type Fixture } from "./rollout-fixture";

test("the renamed executable is accepted as a queue pin", () => withFixture(async (fixture) => {
  const result = await outcome(tryTrial(fixture, "refuse"));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("the ask cannot fit");
  const args = (await readFile(join(fixture.home, "pin-args"), "utf8")).trimEnd().split("\n");
  expect(args.slice(0, 2)).toEqual(["queue", "exec"]);
  expect(args[args.indexOf("--") + 4]).toBe(fixture.checkout);
}, "fastgate"));

test("plain ctl test respects the pending-run fence", () => withFixture(async (fixture) => {
  await mkdir(join(fixture.state, "pending", "ctl-Abc01234"));
  const result = await outcome(spawn(fixture, [fixture.ctl, "test", "fastgate"]));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("ctl-Abc01234 has unsettled evidence");
  expect(await access(join(fixture.home, "cargo-ran")).then(() => true, () => false)).toBe(false);
}));

test("plain ctl refuses an ancestor's flock -o without waiting on itself", () => withFixture(async (fixture) => {
  const result = await outcome(spawn(fixture, [
    "timeout", "5s", "flock", "-o", fixture.fullLock, fixture.ctl, "test", "fastgate",
  ]));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("an outer flock holds");
  expect(result.err).toContain("Run ctl directly");
}));

test("activation refuses a covered run or either legacy guard", () => withFixture(async (fixture) => {
  for (const [flags, lock, message] of [
    ["-s", join(fixture.state, "mode.lock"), "mode interlock is busy"],
    ["-x", join(fixture.state, "mode.lock"), "mode interlock is busy"],
    ["-x", fixture.fullLock, "legacy heavy lock is busy"],
    ["-x", fixture.gateLock, "legacy gate is busy"],
  ]) {
    const result = await outcome(spawn(fixture, [
      "timeout", "5s", "flock", flags, "-o", lock, fixture.ctl, "gate-queue", "activate", key, "1", "256",
    ]));
    expect(result.code, result.err).toBe(3);
    expect(result.err).toContain(message);
    expect(await access(join(fixture.state, "active")).then(() => true, () => false)).toBe(false);
  }
}));

test("plain ctl keeps its exclusive mode lock until its legacy worker exits", () => withFixture(async (fixture) => {
  const repo = await fixtureCheckout(root, join(fixture.home, "checkout"));
  const activate = () => outcome(spawn(fixture, [join(repo, "ctl"), "gate-queue", "activate", key, "1", "256"], "", repo));
  const job = outcome(spawn(fixture, ["timeout", CHILD_HANG_LIMIT, fixture.ctl, "test", "fastgate"], "hold-legacy"));
  try {
    await waitForMarker(join(fixture.home, "cargo-ran"), job);
    const blocked = await activate();
    expect(blocked.code, blocked.err).toBe(3);
    expect(blocked.err).toContain("mode interlock is busy");
  } finally {
    await writeFile(join(fixture.home, "release"), "");
    const completed = await job;
    expect(completed.code, completed.err).toBe(0);
  }
  const enabled = await activate();
  expect(enabled.code, enabled.err).toBe(0);
  expect(await readFile(join(fixture.state, "active"), "utf8")).toBe(`${key} 1 256\n`);
  const rollback = await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "deactivate"]));
  expect(rollback.code, rollback.err).toBe(0);
  expect(await access(join(fixture.state, "active")).then(() => true, () => false)).toBe(false);
}), TEST_HANG_LIMIT_MS);

test("activation accepts pre-queue and fenced slots, and rejects unfenced queued slots", () => withFixture(async (fixture) => {
  const repo = await fixtureCheckout(root, join(fixture.home, "checkout"));
  const pool = join(repo, ".worktrees");
  await mkdir(pool);
  for (const [slot, commit, branch] of [
    [2, firstQueuedCommit + "^", "parked"],
    [3, firstQueuedCommit, "queued"],
    [4, activationFence, "fenced"],
    [5, firstQueuedCommit + "^", null],
    [6, activationFence + "^", null],
    [7, activationFence, null],
  ] as const) {
    const mode = branch === null ? ["--detach"] : ["-b", branch];
    fixtureGit(repo, "worktree", "add", "--quiet", ...mode, join(pool, `slot-${slot}`), commit);
  }
  const activate = () => outcome(spawn(fixture, [join(repo, "ctl"), "gate-queue", "activate", key, "1", "256"], "", repo));
  const blocked = await activate();
  expect(blocked.code, blocked.err).toBe(3);
  expect(blocked.err).toContain("slot-3 (queued)");
  expect(blocked.err).toContain("slot-6 (detached)");
  for (const slot of [2, 4, 5, 7]) expect(blocked.err).not.toContain(`slot-${slot}`);
  expect(await access(join(fixture.state, "active")).then(() => true, () => false)).toBe(false);
  fixtureGit(join(pool, "slot-3"), "merge", "--ff-only", activationFence);
  fixtureGit(join(pool, "slot-6"), "switch", "--quiet", "--detach", activationFence);
  const enabled = await activate();
  expect(enabled.code, enabled.err).toBe(0);
}), 20_000);

test("a refused queued gate cannot cache the green ladder it ran", () => withFixture(async (fixture) => {
  const repo = await fixtureCheckout(root, join(fixture.home, "checkout"));
  const hooks = join(repo, "scripts", "gate");
  for (const rung of ["lint", "typecheck", "test", "check"]) {
    await writeFile(join(hooks, rung + ".sh"), `printf '%s\\n' ${rung} >> "$FG_FIXTURE/ran"\n`);
  }
  await appendFile(join(hooks, "_queue.sh"), "\nfg_queue_verify_inner() { :; }\nfg_gate_memory_high() { :; }\n");
  await writeFile(join(hooks, "queue-enter.sh"), [
    'export FG_CTL_QUEUE_SESSION="$1"',
    ': > "$1/payload-start"',
    'shift 7',
    'exec "$@"',
    '',
  ].join("\n"));
  const gate = (scenario: string) => outcome(spawn(fixture, [
    "env", "GATE_NATIVE=0", join(repo, "ctl"), "gate-queue", "trial", key, "1", "256", "--", "./ctl", "gate", "--all",
  ], scenario, repo));
  const refused = await gate("gate-retired");
  expect(refused.code, refused.err).toBe(3);
  expect(refused.out).toContain("gate --all green");
  expect(refused.err).toContain("cap: check `ctl gate --memory` or `TEST_MEMORY`");
  const cache = join(repo, ".git", "ctl-gate-green");
  expect(await readdir(cache).catch(() => [])).toEqual([]);
  await writeFile(join(hooks, "test.sh"), "exit 1\n");
  const red = await gate("gate-red");
  expect(red.code, red.err).toBe(1);
  expect(await readdir(cache).catch(() => [])).toEqual([]);
  await writeFile(join(hooks, "test.sh"), 'printf "test\\n" >> "$FG_FIXTURE/ran"\n');
  const green = await gate("gate-green");
  expect(green.code, green.out + green.err).toBe(0);
  expect(await readFile(join(fixture.home, "ran"), "utf8")).toBe(
    "lint\ntypecheck\ntest\ncheck\nlint\ntypecheck\nlint\ntypecheck\ntest\ncheck\n",
  );
  expect(await readdir(cache)).toHaveLength(5);
  const reuse = await outcome(spawn(fixture, ["env", "GATE_NATIVE=0", join(repo, "ctl"), "gate", "--all"], "", repo));
  expect(reuse.out).toContain("already green on this tree");
}), 20_000);

test("parallel rungs keep separate verdicts and exact Clippy coverage", () => withFixture(async (fixture) => {
  const repo = await fixtureCheckout(root, join(fixture.home, "checkout"));
  const hooks = join(repo, "scripts", "gate");
  await Promise.all(["apps/fastgate", "tools/parity"].map(dir => mkdir(join(repo, dir), { recursive: true })));
  await appendFile(join(hooks, "_queue.sh"), `
fg_queue_verify_inner() { export FASTGATE_LEASE_THREADS=8 RUST_TEST_THREADS=8 TEST_MEMORY=16G; }
fg_gate_memory_high() { :; }
test_allowed_cores() { echo 0-7; }
`);
  // The pin and manager are fakes here. Test the rung verdicts across the lane boundary.
  await appendFile(join(hooks, "_lanes.sh"), '\nfg_lane_run() { shift; "$@"; }\n');
  await writeFile(join(hooks, "queue-enter.sh"), [
    'export FG_CTL_QUEUE_SESSION="$1"',
    ': > "$1/payload-start"',
    'shift 7',
    'exec "$@"',
  ].join("\n") + "\n");
  const fifo = (name: string) => join(fixture.home, name);
  await outcome(spawn(fixture, ["mkfifo", fifo("test-started"), fifo("check-started")]));
  await writeFile(join(hooks, "lint.sh"), [
    'set -eu',
    'read -r ready < "$FG_FIXTURE/test-started"',
    'read -r ready < "$FG_FIXTURE/check-started"',
    'test "$FG_CTL_WORKER_THREADS" -eq 1',
    'printf "fastgate\\n" >&3',
  ].join("\n"));
  await writeFile(join(hooks, "typecheck.sh"), 'test "$*" = parity && echo "typechecked parity directly"\n');
  await writeFile(join(hooks, "test.sh"), 'echo ready > "$FG_FIXTURE/test-started"\nexit "$(cat "$FG_FIXTURE/test-code")"\n');
  await writeFile(join(hooks, "check.sh"), 'echo ready > "$FG_FIXTURE/check-started"\necho "check ran"\n');
  const gate = () => outcome(spawn(fixture, [
    "timeout", "10s", "env", "TEST_CPUS=", "TEST_MEMORY=16G", "CTL_MERGE=1", "GATE_NATIVE=0", join(repo, "ctl"),
    "gate-queue", "trial", key, "8", "16384", "--", "./ctl", "gate", "--all",
  ], "gate-green", repo));
  const receipts = join(repo, ".git", "ctl-gate-green");
  for (const code of [1, 3, 0]) {
    await writeFile(fifo("test-code"), String(code));
    const result = await gate();
    expect(result.code, result.err + result.out).toBe(code);
    expect(result.out).toContain("covered by successful Clippy");
    expect(result.out).toContain("typechecked parity directly");
    expect(result.out).toContain("check ran");
    expect(await readdir(receipts).catch(() => [])).toHaveLength(code === 0 ? 5 : 0);
  }
  const repeated = await gate();
  expect(repeated.code, repeated.err + repeated.out).toBe(0);
  expect(repeated.out).toContain("check ran");
  expect(repeated.out).toContain("typechecked parity directly");
}), 35_000);

async function checkNeverLaunched(fixture: Fixture, code: number) {
  expect(await readdir(join(fixture.state, "pending"))).toEqual([]);
  const [id] = await readdir(join(fixture.state, "receipts"));
  expect(id).toMatch(/^ctl-\w{8}$/);
  expect(await readFile(join(fixture.state, "receipts", id, "never-launched"), "utf8")).toBe(`${code}\n`);
}

test("an exit 2 before launch archives the pin's diagnostic and clears pending", () => withFixture(async (fixture) => {
  const result = await outcome(tryTrial(fixture, "refuse"));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("the ask cannot fit");
  await checkNeverLaunched(fixture, 2);
}));

test("a pin crash before launch is archived when the queue and manager prove it is clear", () => withFixture(async (fixture) => {
  const result = await outcome(tryTrial(fixture, "crash"));
  expect(result.code, result.err).toBe(3);
  await checkNeverLaunched(fixture, 70);
}));

test("an interrupted not-run report settles with exit 130", () => withFixture(async (fixture) => {
  const result = await outcome(tryTrial(fixture, "not-run"));
  expect(result.code, result.err).toBe(130);
  await checkNeverLaunched(fixture, 130);
}));

test("a pin's success without the wrapper handoff never clears the fence", () => withFixture(async (fixture) => {
  const result = await outcome(tryTrial(fixture, "false-pass"));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("a pass without a payload handoff");
  expect(await readdir(join(fixture.state, "pending"))).toHaveLength(1);
  expect(await readdir(join(fixture.state, "receipts"))).toEqual([]);
}));

test("SIGINT during admission preserves 130 even when the pin wrote no report", () => withFixture(async (fixture) => {
  const child = tryTrial(fixture, "wait", ["setsid"]);
  const result = outcome(child);
  try {
    await waitForMarker(join(fixture.home, "waiting"), result);
    process.kill(-child.pid, "SIGINT");
    const interrupted = await result;
    expect(interrupted.code, interrupted.err).toBe(130);
    await checkNeverLaunched(fixture, 130);
  } finally {
    if (child.exitCode === null) process.kill(-child.pid, "SIGKILL");
    await result;
  }
}), TEST_HANG_LIMIT_MS);

test("queued output arrives before exit and the receipt relay only emits the remaining bytes", () => withFixture(async (fixture) => {
  const child = tryTrial(fixture, "live-output", ["timeout", CHILD_HANG_LIMIT]);
  const errors = new Response(child.stderr).text();
  const reader = child.stdout.getReader();
  const decoder = new TextDecoder();
  let output = "";
  try {
    while (!output.includes("first output\n")) {
      const chunk = await reader.read();
      if (chunk.done) break;
      output += decoder.decode(chunk.value, { stream: true });
    }
    expect(output).toBe("first output\n");
    expect(child.exitCode).toBeNull();
  } finally {
    await writeFile(join(fixture.home, "release"), "");
    for (;;) {
      const chunk = await reader.read();
      if (chunk.done) break;
      output += decoder.decode(chunk.value, { stream: true });
    }
    output += decoder.decode();
    await child.exited;
  }
  expect(child.exitCode, await errors).toBe(0);
  expect(output).toBe("first output\nlast output\n");
  expect(await errors).toContain("gate queue log:");
  expect(await errors).toContain("gate queue receipt:");
}), TEST_HANG_LIMIT_MS);

test("settle rejects live, started or unreadable evidence before archiving a missing report", () => withFixture(async (fixture) => {
  const id = "ctl-Abc01234";
  const session = join(fixture.state, "pending", id);
  const started = join(session, "payload-start");
  const units = join(fixture.home, "units");
  const queue = join(fixture.home, "queue.json");
  await mkdir(session, { mode: 0o700 });
  await writeFile(join(session, "request"), `${fixture.checkout}\n${fixture.binary}\n`, { mode: 0o600 });
  await writeFile(join(session, "exec.json"), "", { mode: 0o600 });
  await writeFile(join(session, "pin-exit"), "2\n", { mode: 0o600 });
  const settle = () => outcome(spawn(fixture, [fixture.ctl, "gate-queue", "settle", "--not-launched", id]));

  for (const snapshot of [
    { ok: true, queue: { running: [{ run: id }], waiting: [], damaged: [] } },
    { ok: true, queue: { running: [], waiting: [{ run: id }], damaged: [] } },
    { ok: true, queue: { running: [], waiting: [], damaged: [{ run: id }] } },
  ]) {
    await writeFile(queue, JSON.stringify(snapshot));
    expect((await settle()).err).toContain("could not prove");
  }
  await writeFile(queue, idle);
  await writeFile(units, `fixture.scope loaded active running fast-gate launch ${id}+handle.ack\n`);
  expect((await settle()).err).toContain("could not prove");
  await writeFile(units, "");
  await writeFile(started, "");
  expect((await settle()).err).toContain("could not prove");
  await rm(started);
  expect((await settle()).err).toContain("never launched its payload");
  await checkNeverLaunched(fixture, 2);
}));

async function startedWithoutVerdict(fixture: Fixture, id: string) {
  const session = join(fixture.state, "pending", id);
  await mkdir(session, { mode: 0o700 });
  await writeFile(join(session, "request"), `${fixture.checkout}\n${fixture.binary}\n`, { mode: 0o600 });
  await writeFile(join(session, "exec.json"), "", { mode: 0o600 });
  await writeFile(join(session, "payload-start"), "", { mode: 0o600 });
  return session;
}

const exists = (path: string) => access(path).then(() => true, () => false);

test("settle --retired archives a started run with no verdict and reopens legacy", () => withFixture(async (fixture) => {
  const id = "ctl-Ret01234";
  await startedWithoutVerdict(fixture, id);
  expect((await outcome(spawn(fixture, [fixture.ctl, "test", "fastgate"]))).err).toContain(`${id} has unsettled evidence`);
  expect((await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "settle", "--not-launched", id]))).err)
    .toContain("could not prove");

  const result = await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "settle", "--retired", id]));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain(`run ${id} retired without a verdict; nothing from it is still running`);
  expect(await readdir(join(fixture.state, "pending"))).toEqual([]);
  expect(await readFile(join(fixture.state, "receipts", id, "retired"), "utf8")).toBe("3\n");
  expect(await exists(join(fixture.state, "receipts", id, "never-launched"))).toBe(false);

  const legacy = await outcome(spawn(fixture, [fixture.ctl, "test", "fastgate"]));
  expect(legacy.err).not.toContain("unsettled evidence");
  expect(await exists(join(fixture.home, "cargo-ran"))).toBe(true);
}));

test("settle --retired keeps a run that is still queued, still loaded or already judged", () => withFixture(async (fixture) => {
  const id = "ctl-Ret56789";
  const session = await startedWithoutVerdict(fixture, id);
  const units = join(fixture.home, "units");
  const queue = join(fixture.home, "queue.json");
  const retire = () => outcome(spawn(fixture, [fixture.ctl, "gate-queue", "settle", "--retired", id]));
  const kept = async (message: string) => {
    const result = await retire();
    expect(result.code, result.err).toBe(3);
    expect(result.err).toContain(message);
    expect(result.err).not.toContain("retired without a verdict");
    expect(await readdir(join(fixture.state, "pending"))).toEqual([id]);
  };

  for (const snapshot of [
    { ok: true, queue: { running: [{ run: id }], waiting: [], damaged: [] } },
    { ok: true, queue: { running: [], waiting: [{ run: id }], damaged: [] } },
  ]) {
    await writeFile(queue, JSON.stringify(snapshot));
    await kept("the queue still lists it");
  }
  await writeFile(queue, JSON.stringify({ ok: true, queue: { running: [], waiting: [], damaged: [{ run: id }] } }));
  await kept("could not be read or reports damaged entries");
  await writeFile(queue, idle);
  await writeFile(units, `fixture.slice loaded active active fast-gate launch ${id}+handle.ack\n`);
  await kept("its launch unit is still loaded");
  await writeFile(units, "");
  await writeFile(join(session, "pin-exit"), "0\n", { mode: 0o600 });
  await kept("contradictory pin exit record");
  await rm(join(session, "pin-exit"));
  await writeFile(join(session, "exec.json"), JSON.stringify({ exit_code: 1, exec: { run: id } }), { mode: 0o600 });
  await kept(`has a terminal verdict. Use settle ${id}`);
  expect(await exists(join(fixture.state, "receipts", id))).toBe(false);
}));

test("the launcher records refusals before a payload reaches the scope check", () => withFixture(async (fixture) => {
  const result = await outcome(spawn(fixture, [
    "bash", "scripts/gate/queue-enter.sh", fixture.home, "/wrong/path", "268435456", "1", "1", "1", "--", "false",
  ]));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("not in its registered checkout");
  expect(await readFile(join(fixture.home, "scope-refused"), "utf8")).toBe("");
  expect(await access(join(fixture.home, "payload-start")).then(() => true, () => false)).toBe(false);
}));
