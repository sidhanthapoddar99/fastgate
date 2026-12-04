import { expect, test } from "bun:test";
import { access, mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { availableParallelism, userInfo } from "node:os";
import { join } from "node:path";
import { CHILD_HANG_LIMIT, TEST_HANG_LIMIT_MS, readMarker, waitFor, waitForMarker } from "./fixture-wait";
import { key, outcome, spawn, tryTrial, withFixture, type Fixture } from "./rollout-fixture";

function runCtl(fixture: Fixture, ...args: string[]) {
  return outcome(spawn(fixture, ["timeout", CHILD_HANG_LIMIT, fixture.ctl, "gate-queue", ...args]));
}

function exclusive(fixture: Fixture, lock: string, ...args: string[]) {
  return outcome(spawn(fixture, ["timeout", CHILD_HANG_LIMIT, "flock", "-x", ...args, lock, "true"]));
}

function hold(fixture: Fixture, lock: string, mode: "-s" | "-x", label: string) {
  return outcome(spawn(fixture, ["timeout", CHILD_HANG_LIMIT, "flock", mode, lock, "bash", "-ec",
    'touch "$FG_FIXTURE/$1-ready"; until [[ -e $FG_FIXTURE/$1-release ]]; do sleep .05; done',
    "fixture", label,
  ]));
}

async function waitForWriter(fixture: Fixture, lock: string, writer: ReturnType<typeof hold>) {
  const info = await outcome(spawn(fixture, ["stat", "-Lc", "%Hd %Ld %i", "--", lock]));
  expect(info.code).toBe(0);
  const [major, minor, inode] = info.out.trim().split(" ");
  const key = [major!, minor!].map(part => Number(part).toString(16).padStart(2, "0")).join(":") + ":" + inode;
  await waitFor(async () => (await readFile("/proc/locks", "utf8")).split("\n").find(line => {
    const [, arrow, kind, , mode, , identity] = line.trim().split(/\s+/);
    return arrow === "->" && kind === "FLOCK" && mode === "WRITE" && identity === key;
  }), "the exclusive kernel waiter", writer);
}

function queuedTrial(fixture: Fixture, errorLog: string) {
  return outcome(tryTrial(fixture, "live-output", [
    "timeout", CHILD_HANG_LIMIT, "bash", "-c", 'log=$1; shift; exec "$@" 2>"$log"', "fixture", errorLog,
  ])).then(async result => ({ ...result, err: (await readMarker(errorLog)) ?? result.err }));
}

test("closing child fence copies preserves parent locks and unrelated descriptors", () => withFixture(async fixture => {
  const result = await outcome(spawn(fixture, ["bash", "-ec", `
    source scripts/gate/_queue-fd.sh
    exec {fence}>>"$1" {other}<"$2"
    flock -s "$fence"
    copies=$(fg_queue_fence_copies "$BASHPID" "$fence")
    (
      ! fg_queue_close_fence_copies "$fence:0:0"
      [[ -L /proc/$BASHPID/fd/$fence ]]
      fg_queue_close_fence_copies "$copies"
      [[ ! -L /proc/$BASHPID/fd/$fence ]]
      [[ -L /proc/$BASHPID/fd/$other ]]
      ! flock -xn "$1" true
    )
    [[ -L /proc/$BASHPID/fd/$fence ]]
    ! flock -xn "$1" true
  `, "fixture", fixture.fullLock, "/dev/null"]));
  expect(result.code, result.err).toBe(0);
}));

async function waitForQueuedLock(fixture: Fixture, lock: string, errorLog: string, job: ReturnType<typeof queuedTrial>) {
  const waiting = async () => (await readMarker(errorLog))?.split("\n").some(
    line => line.includes("gate queue: waiting for ") && line.endsWith(`(${lock})`),
  );
  const started = () => access(join(fixture.home, "pin-args")).then(() => true, () => false);
  await waitFor(async () => await waiting() || await started() || undefined, `queued work to reach ${lock}`, job);
  expect(await waiting()).toBe(true);
  expect(await started()).toBe(false);
}

for (const label of ["full-suite", "mode"] as const) {
  test(`new queued work waits behind a pending exclusive ${label} taker`, () => withFixture(async (fixture) => {
    const lock = label === "full-suite" ? fixture.fullLock : join(fixture.state, "mode.lock");
    const ready = (name: string, worker: ReturnType<typeof hold>) =>
      waitForMarker(join(fixture.home, name + "-ready"), worker);
    const release = (name: string) => writeFile(join(fixture.home, name + "-release"), "");
    const holder = hold(fixture, lock, "-s", "reader");
    let writer: ReturnType<typeof hold> | undefined;
    let queued: ReturnType<typeof outcome> | undefined;
    try {
      await ready("reader", holder);
      writer = hold(fixture, lock, "-x", "writer");
      await waitForWriter(fixture, lock, writer);
      const errorLog = join(fixture.home, "late-stderr");
      queued = queuedTrial(fixture, errorLog);
      await waitForQueuedLock(fixture, lock, errorLog, queued);
      await release("reader");
      await ready("writer", writer);
      expect(await readMarker(join(fixture.home, "pin-args"))).toBeUndefined();
    } finally {
      await release("reader");
      await release("writer");
      await writeFile(join(fixture.home, "release"), "");
      await Promise.all([holder, writer, queued]);
    }
    expect((await holder).code).toBe(0);
    expect((await writer)?.code).toBe(0);
    expect((await queued)?.code).toBe(0);
  }), TEST_HANG_LIMIT_MS);
}

for (const [name, label] of [["fullLock", "full-suite lock"], ["gateLock", "CTL gate lock"]] as const) {
  test(`an older exclusive ${label} taker waits for queued work`, () => withFixture(async (fixture) => {
    const job = outcome(tryTrial(fixture, "live-output", ["timeout", CHILD_HANG_LIMIT]));
    try {
      await waitForMarker(join(fixture.home, "pin-args"), job);
      expect((await exclusive(fixture, fixture[name], "-n")).code).toBe(1);
      const old = exclusive(fixture, fixture[name]);
      await writeFile(join(fixture.home, "release"), "");
      expect((await job).code).toBe(0);
      expect((await old).code).toBe(0);
    } finally {
      await writeFile(join(fixture.home, "release"), "");
      await job;
    }
  }), TEST_HANG_LIMIT_MS);

  test(`queued work waits for an older exclusive ${label} taker`, () => withFixture(async (fixture) => {
    const old = hold(fixture, fixture[name], "-x", "old");
    let job: ReturnType<typeof queuedTrial> | undefined;
    try {
      await waitForMarker(join(fixture.home, "old-ready"), old);
      const errorLog = join(fixture.home, "queued-stderr");
      job = queuedTrial(fixture, errorLog);
      await waitForQueuedLock(fixture, fixture[name], errorLog, job);
      expect((await runCtl(fixture, "activate", key, "1", "256")).err).toContain("mode interlock is busy");
    } finally {
      await writeFile(join(fixture.home, "old-release"), "");
      await writeFile(join(fixture.home, "release"), "");
      await old;
      await job;
    }
    expect((await old).code).toBe(0);
    expect((await job)?.code).toBe(0);
  }), TEST_HANG_LIMIT_MS);
}

test("the queued fence leaves Studio's separate CTL lock available", () => withFixture(async (fixture) => {
  const studio = join(fixture.home, `neurasutra-studio-gate-${userInfo().uid}.lock`);
  await writeFile(studio, "studio holder\n");
  const job = outcome(tryTrial(fixture, "live-output", ["timeout", CHILD_HANG_LIMIT]));
  try {
    await waitForMarker(join(fixture.home, "pin-args"), job);
    expect((await exclusive(fixture, studio, "-n")).code).toBe(0);
    expect(await readFile(studio, "utf8")).toBe("studio holder\n");
  } finally {
    await writeFile(join(fixture.home, "release"), "");
    await job;
  }
  expect((await job).code).toBe(0);
}), TEST_HANG_LIMIT_MS);

test("deactivation closes admission and lets an already selected pin settle", () => withFixture(async (fixture) => {
  await writeFile(join(fixture.state, "active"), `${key} 1 256\n`, { mode: 0o600 });
  const job = outcome(spawn(fixture, ["timeout", CHILD_HANG_LIMIT, fixture.ctl, "gate-queue", "run", "--", "true"], "hold-profile"));
  let drain: ReturnType<typeof runCtl> | undefined;
  try {
    await waitForMarker(join(fixture.home, "profile-ready"), job);
    drain = runCtl(fixture, "deactivate");
    await waitForMarker(join(fixture.state, "draining"), drain);
    expect(await readdir(join(fixture.state, "pending"))).toEqual([]);
    for (const attempt of [
      await outcome(tryTrial(fixture, "false-pass", ["timeout", "3s"])),
      await runCtl(fixture, "run", "--", "false"),
    ]) {
      expect(attempt.code, attempt.err).toBe(3);
      expect(attempt.err).toContain("deactivation is draining");
    }
    await writeFile(join(fixture.home, "profile-release"), "");
    await waitForMarker(join(fixture.home, "pin-args"), job);
    const [id] = await readdir(join(fixture.state, "pending"));
    expect(id).toMatch(/^ctl-/);
    const status = await runCtl(fixture, "status");
    expect(status.out).toContain("draining");
    expect(status.out).toContain(id);
  } finally {
    await writeFile(join(fixture.home, "profile-release"), "");
    await writeFile(join(fixture.home, "release"), "");
    await job;
    await drain;
  }
  expect((await job).code).toBe(0);
  expect((await drain)?.code).toBe(0);
  expect((await drain)?.err).toContain("waiting for queued work to settle");
  expect((await runCtl(fixture, "status")).out.trim()).toBe("legacy is the default");
}), TEST_HANG_LIMIT_MS);

test("a timed-out drain stays closed until pending work is resolved", () => withFixture(async (fixture) => {
  const job = outcome(tryTrial(fixture, "live-output", ["timeout", CHILD_HANG_LIMIT]));
  try {
    await waitForMarker(join(fixture.home, "pin-args"), job);
    const timedOut = await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "deactivate"], "drain-timeout"));
    expect(timedOut.code).toBe(3);
    expect(timedOut.err).toContain("deactivation is still draining");
  } finally {
    await writeFile(join(fixture.home, "release"), "");
    expect((await job).code).toBe(0);
  }
  const id = "ctl-Abc01234";
  const session = join(fixture.state, "pending", id);
  // Simulate a pre-drain CTL that published a pin between deactivate attempts.
  await writeFile(join(fixture.state, "active"), `${key} 1 256\n`, { mode: 0o600 });
  await mkdir(session, { mode: 0o700 });
  await writeFile(join(session, "exec.json"), JSON.stringify({
    exit_code: 3, exec: { run: id, ended: "not-run", exit_code: null },
  }), { mode: 0o600 });
  expect((await runCtl(fixture, "activate", key, "1", "256")).err).toContain("deactivation is draining");
  expect((await runCtl(fixture, "deactivate")).err).toContain(id + " has unsettled evidence");
  expect(await readdir(fixture.state)).not.toContain("active");
  expect((await runCtl(fixture, "settle", id)).err).toContain("never launched its payload");
  expect((await runCtl(fixture, "deactivate")).code).toBe(0);
  expect((await runCtl(fixture, "status")).out.trim()).toBe("legacy is the default");
}), TEST_HANG_LIMIT_MS);

test("a queued test width can exceed the compiler width", () => withFixture(async (fixture) => {
  const job = await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "trial", key, "4", "256", "--", "false"], "refuse"));
  expect(job.code, job.err).toBe(3);
  const args = (await readFile(join(fixture.home, "pin-args"), "utf8")).trimEnd().split("\n");
  const width = Math.min(4, availableParallelism());
  expect(args[args.indexOf("--threads") + 1]).toBe(`1-${width}`);
  const work = args.indexOf("--");
  expect(args.slice(work + 6, work + 9)).toEqual([String(width), "1", String(width)]);
}));
