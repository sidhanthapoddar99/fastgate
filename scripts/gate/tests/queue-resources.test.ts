import { expect, test } from "bun:test";
import { access, mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fixtureCheckout } from "./fixture-env";
import { key, outcome, root, spawn, withFixture, type Fixture } from "./rollout-fixture";

async function runWithRequest(fixture: Fixture, ...args: string[]) {
  await writeFile(join(fixture.state, "active"), `${key} 4 256\n`, { mode: 0o600 });
  const result = await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "run", ...args], "refuse"));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("the ask cannot fit");
  return (await readFile(join(fixture.home, "pin-args"), "utf8")).trimEnd().split("\n");
}

async function workerArgs(fixture: Fixture, argv: string[], scenario = "refuse-estimate") {
  await writeFile(join(fixture.state, "active"), `${key} 4 4096\n`, { mode: 0o600 });
  const result = await outcome(spawn(fixture, argv, scenario));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("the ask cannot fit");
  return (await readFile(join(fixture.home, "pin-args"), "utf8")).trimEnd().split("\n");
}

function estimateKey(args: string[]) {
  return args.find(arg => arg.startsWith("--estimate="));
}

test("postsubmit refuses an undersized active profile before queue admission", () => withFixture(async fixture => {
  const reports = join(fixture.home, "postsubmit");
  await mkdir(reports, { mode: 0o700 });
  await writeFile(join(fixture.state, "active"), `${key} 4 4096\n`, { mode: 0o600 });
  const result = await outcome(spawn(fixture, [
    "env", "FG_LANDING_POSTSUBMIT=1", `FG_LANDING_POSTSUBMIT_DIR=${reports}`,
    fixture.ctl, "gate-queue", "run", "--", "true",
  ], "refuse"));
  expect(result.code, result.err).toBe(3);
  const diagnostic = JSON.parse(await readFile(join(reports, "queue-admission.json"), "utf8"));
  expect(diagnostic.code).toBe("FG8030");
  expect(diagnostic.cause).toContain("8 threads and 16 GiB");
  expect(await readdir(join(fixture.state, "pending"))).toEqual([]);
}));

test("trusted test and lint workers opt into stable, workload-specific estimates", () => withFixture(async fixture => {
  const run = (...args: string[]) => workerArgs(fixture, ["env", "TEST_RESULTS_CACHE=0", fixture.ctl, ...args]);
  const first = await run("test", "fastgate");
  const stable = estimateKey(first);
  expect(stable).toMatch(/^--estimate=ctl-[a-f0-9]{60}$/);
  expect(first).toContain("estimated");
  expect(first).toContain("--estimate-mode=managed-rebuild");
  expect(estimateKey(await run("test", "fastgate"))).toBe(stable);
  expect(estimateKey(await run("test", "fastgate", "parity"))).not.toBe(stable);
  expect(estimateKey(await run("gate", "lint", "fastgate"))).toMatch(/^--estimate=ctl-/);
  expect(estimateKey(await run("gate", "typecheck", "fastgate"))).toMatch(/^--estimate=ctl-/);
  expect(estimateKey(await run("parity", "filter phrase"))).toMatch(/^--estimate=ctl-/);
}, "fastgate"));

test("cached, staged-only, arbitrary and unsupported workers keep their declared requests", () => withFixture(async fixture => {
  for (const argv of [
    ["env", "GATE_NATIVE=0", "TEST_RESULTS_CACHE=1", fixture.ctl, "test", "fastgate"],
    ["env", "TEST_RESULTS_CACHE=0", fixture.ctl, "gate", "lint", "--staged", "fastgate"],
    [fixture.ctl, "gate-queue", "run", "--", "bash", join(fixture.checkout, "scripts/test/test.sh"), "fastgate"],
  ]) {
    expect(estimateKey(await workerArgs(fixture, argv))).toBeUndefined();
  }
  expect(estimateKey(await workerArgs(fixture, [fixture.ctl, "test", "fastgate"], "refuse"))).toBeUndefined();
  expect(estimateKey(await workerArgs(fixture, [fixture.ctl, "test", "fastgate"], "refuse-old-estimate"))).toBeUndefined();
}, "fastgate"));

test("a managed cap retry archives the first attempt and publishes only the ceiling pass", () => withFixture(async fixture => {
  const repo = await fixtureCheckout(root, join(fixture.home, "checkout"));
  await mkdir(join(repo, "apps", "fastgate"), { recursive: true });
  await writeFile(join(fixture.state, "active"), `${key} 1 512\n`, { mode: 0o600 });
  const result = await outcome(spawn(fixture, [
    "env", "TEST_MEMORY=512M", "TEST_RESULTS_CACHE=0", join(repo, "ctl"), "test", "fastgate",
  ], "resource-retry-pass", repo));
  expect(result.code, result.err).toBe(0);
  expect(result.out).toBe("successful attempt output\n");
  const attempts = (await readFile(join(fixture.home, "attempts"), "utf8")).trim().split("\n");
  const [[first, firstMode, firstKey], [second, secondMode, secondKey]] = attempts.map(line => line.split(" "));
  expect([firstMode, secondMode]).toEqual(["managed-rebuild", "rebuild-ceiling"]);
  expect(firstKey).toMatch(/^--estimate=ctl-/);
  expect(secondKey).toBe(firstKey);
  expect(first).not.toBe(second);
  expect(await readdir(join(fixture.state, "pending"))).toEqual([]);
  expect((await readdir(join(fixture.state, "receipts"))).sort()).toEqual([first, second].sort());
  expect(await readdir(join(repo, ".git", "ctl-gate-green"))).toEqual([`${"b".repeat(40)}.all.all`]);
}, "fastgate"), 15_000);

test("a full-ceiling refusal cannot request a third attempt", () => withFixture(async fixture => {
  const result = await outcome(spawn(fixture, [
    fixture.ctl, "gate-queue", "trial", key, "1", "512", "--memory", "512M", "--estimate", "format", "--", "true",
  ], "resource-retry-twice"));
  expect(result.code, result.err).toBe(3);
  const attempts = (await readFile(join(fixture.home, "attempts"), "utf8")).trim().split("\n");
  expect(attempts.map(line => line.split(" ")[1])).toEqual(["managed", "ceiling"]);
}, "fastgate"));

test("a contradictory retry receipt cannot launch another command", () => withFixture(async fixture => {
  const result = await outcome(spawn(fixture, [
    fixture.ctl, "gate-queue", "trial", key, "1", "512", "--memory", "512M", "--estimate", "format", "--", "true",
  ], "resource-retry-invalid"));
  expect(result.code, result.err).toBe(3);
  const attempts = (await readFile(join(fixture.home, "attempts"), "utf8")).trim().split("\n");
  expect(attempts.map(line => line.split(" ")[1])).toEqual(["managed"]);
}, "fastgate"));

test("an interrupt prevents replay after a proved cap exhaustion", () => withFixture(async fixture => {
  const result = await outcome(spawn(fixture, [
    fixture.ctl, "gate-queue", "trial", key, "1", "512", "--memory", "512M", "--estimate", "format", "--", "true",
  ], "resource-retry-interrupt"));
  expect(result.code, result.err).toBe(130);
  const attempts = (await readFile(join(fixture.home, "attempts"), "utf8")).trim().split("\n");
  expect(attempts.map(line => line.split(" ")[1])).toEqual(["managed"]);
  expect(await readdir(join(fixture.state, "pending"))).toEqual([]);
}, "fastgate"));

test("whole gate estimates require a full plan that bypasses green receipts", () => withFixture(async fixture => {
  const run = (...args: string[]) => workerArgs(fixture, ["env", "TEST_RESULTS_CACHE=0", fixture.ctl, "gate",
    "--build-jobs", "1", ...args]);
  expect(estimateKey(await run("--all", "--rerun"))).toMatch(/^--estimate=ctl-/);
  expect(estimateKey(await run("--changed", "--rerun"))).toBeUndefined();
}, "fastgate"));

test("gate-queue run sends explicit threads and memory to the queue plan", () => withFixture(async fixture => {
  const args = await runWithRequest(fixture, "--memory", "768M", "--in", fixture.checkout, "--threads", "1", "--",
    "printf", "%s\\n", "--memory");
  expect(args[args.indexOf("--threads") + 1]).toBe("1");
  expect(args[args.indexOf("--memory") + 1]).toBe("768MiB");
  const payload = args.indexOf("--");
  expect(args.slice(payload + 5, payload + 7)).toEqual([String(768 * 1048576), "1"]);
  expect(args.slice(-5, -3)).toEqual(["exact-threads", "--"]);
  expect(args.slice(-3)).toEqual(["printf", "%s\\n", "--memory"]);
}));

test("gate-queue run --short asks the edit lane for a small grant", () => withFixture(async fixture => {
  const args = await runWithRequest(fixture, "--short", "--", "true");
  expect(args.slice(0, args.indexOf("--"))).toContain("--edit");
  expect(args[args.indexOf("--threads") + 1]).toBe("1");
  expect(args[args.indexOf("--memory") + 1]).toBe("512MiB");
}));

test("gate-queue run passes the explicit estimate key and its memory ceiling", () => withFixture(async fixture => {
  const args = await runWithRequest(fixture, "--estimate", "fastgate-fmt", "--memory", "768M", "--", "true");
  expect(args).toContain("--estimate=fastgate-fmt");
  expect(args[args.indexOf("--memory") + 1]).toBe("768MiB");
  expect(args.slice(-3)).toEqual(["estimated", "--", "true"]);
}));

test("gate-queue trial passes resource options to the staged pin", () => withFixture(async fixture => {
  const result = await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "trial", key, "4", "1024", "--short",
    "--threads", "1", "--memory", "768M", "--estimate", "fastgate-fmt", "--", "true"], "refuse"));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("the ask cannot fit");
  const args = (await readFile(join(fixture.home, "pin-args"), "utf8")).trimEnd().split("\n");
  expect(args.slice(0, args.indexOf("--"))).toContain("--edit");
  expect(args[args.indexOf("--threads") + 1]).toBe("1");
  expect(args[args.indexOf("--memory") + 1]).toBe("768MiB");
  expect(args).toContain("--estimate=fastgate-fmt");
  expect(args.slice(-4)).toEqual(["estimated", "exact-threads", "--", "true"]);
}));

test("gate-queue rejects a malformed estimate key before opening a lease", () => withFixture(async fixture => {
  await writeFile(join(fixture.state, "active"), `${key} 4 256\n`, { mode: 0o600 });
  for (const invalid of ["bad/key", "é", "a".repeat(65)]) {
    const result = await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "run", "--estimate", invalid, "--", "true"], "refuse"));
    expect(result.code, result.err).toBe(1);
    expect(result.err).toContain("--estimate needs a workload name");
  }
  expect(await access(join(fixture.home, "pin-args")).then(() => true, () => false)).toBe(false);
}));

test("gate-queue run does not drop an explicit grant when no queue pin is active", () => withFixture(async fixture => {
  const result = await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "run", "--threads", "1", "--", "cargo"]));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("requires an active queue pin");
  expect(await access(join(fixture.home, "cargo-ran")).then(() => true, () => false)).toBe(false);
}));

test("gate-queue run refuses a thread count outside the active profile", () => withFixture(async fixture => {
  await writeFile(join(fixture.state, "active"), `${key} 1 256\n`, { mode: 0o600 });
  const result = await outcome(spawn(fixture, [fixture.ctl, "gate-queue", "run", "--threads", "2", "--", "cargo"]));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("--threads exceeds the available width (1)");
  expect(await access(join(fixture.home, "pin-args")).then(() => true, () => false)).toBe(false);
}));

test("an enclosing job cannot silently override a new resource request", () => withFixture(async fixture => {
  const result = await outcome(spawn(fixture, ["env", "GATE_LID=1", fixture.ctl, "gate-queue", "run", "--short", "--", "cargo"]));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("resource options require a new queue lease");
  expect(await access(join(fixture.home, "cargo-ran")).then(() => true, () => false)).toBe(false);
}));

test("estimated memory is bounded by the request and still verified against the live scope", () => withFixture(async fixture => {
  const verify = (bound: string, observed: string, mode: string, minThreads = "1") => outcome(spawn(fixture, ["bash", "-ec", `
    source scripts/gate/_queue-scope.sh
    fg_queue_cgroup() { printf '/fixture.slice/fixture.scope\\n'; }
    fg_queue_unit_claim() { printf 'fast-gate launch ctl-Abc01234+fixture.ack\\n'; }
    fg_queue_limit_matches() { [[ $1 == /fixture.slice && $2 == 268435456 ]]; }
    FASTGATE_LEASE=ctl-Abc01234 FASTGATE_LEASE_MEMORY=$2 FASTGATE_LEASE_THREADS=1
    fg_queue_scope ctl-Abc01234 "$1" 2 "$3" "$4"
  `, "fixture", bound, observed, mode, minThreads]));
  const accepted = await verify("805306368", "268435456", "estimated");
  expect(accepted.code, accepted.err).toBe(0);
  expect(accepted.out.trimEnd().split("\n").at(-2)).toBe("268435456");
  for (const [bound, observed, mode] of [
    ["805306368", "268435456", "exact"],
    ["134217728", "268435456", "estimated"],
    ["805306368", "134217728", "estimated"],
    ["805306368", "0", "estimated"],
  ]) {
    expect((await verify(bound!, observed!, mode!)).code).toBe(1);
  }
  for (const [bound, mode] of [["268435456", "exact"], ["805306368", "estimated"]]) {
    expect((await verify(bound!, "268435456", mode!, "2")).code).toBe(1);
  }
}));
