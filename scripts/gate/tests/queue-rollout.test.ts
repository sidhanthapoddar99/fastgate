import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { access, appendFile, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { activationFloor, fixtureCheckout, fixtureEnv, fixtureGit } from "./fixture-env";

const root = resolve(import.meta.dir, "../../..");
const ctl = join(root, "ctl");
const commit = "a".repeat(40);
const key = `0.1.63-${commit}`;
const idle = JSON.stringify({ ok: true, queue: { running: [], waiting: [], damaged: [] } });

type Fixture = Awaited<ReturnType<typeof createFixture>>;

async function createFixture() {
  const home = await mkdtemp(join(tmpdir(), "fg-gate-rollout-"));
  const tools = join(home, "bin");
  const state = join(home, ".local", "state", "fast-gate-dev");
  const pin = join(state, "pins", key);
  const fullLock = join(home, ".cache", "fast-gate-agent", "full-suite.lock");
  const gateLock = join(home, "ctl-gate.lock");
  await mkdir(tools);
  await mkdir(pin, { recursive: true, mode: 0o700 });
  await mkdir(join(state, "pending"), { mode: 0o700 });
  await mkdir(join(state, "receipts"), { mode: 0o700 });
  await mkdir(resolve(fullLock, ".."), { recursive: true });
  await writeFile(join(state, "mode.lock"), "", { mode: 0o600 });

  async function script(tool: string, body: string) {
    const contents = "#!/bin/bash\nset -eu\n" + body + "\n";
    await writeFile(tool, contents, { mode: 0o500 });
    return contents;
  }

  await script(join(tools, "getent"), `
    if [[ $1 == passwd && $2 == "$EUID" ]]; then
      printf 'fixture:x:%s:%s::%s:/bin/bash\\n' "$EUID" "$(id -g)" "$FG_FIXTURE"
    else
      exec /usr/bin/getent "$@"
    fi
  `);
  await script(join(tools, "cargo"), `
    touch "$FG_FIXTURE/cargo-ran"
    if [[ $FG_PIN_SCENARIO == hold-legacy ]]; then
      until [[ -e $FG_FIXTURE/release ]]; do sleep .05; done
    fi
  `);
  await script(join(tools, "systemctl"), '[[ $* == "--user list-units "* ]]; cat "$FG_FIXTURE/units"');
  // Exercise the wrapper and its inherited locks inside the test rung's lid.
  await script(join(tools, "systemd-run"), 'while [[ $1 != -- ]]; do shift; done; shift; exec "$@"');
  await writeFile(join(home, "units"), "");
  await writeFile(join(home, "queue.json"), idle);
  const binary = join(pin, "binary");
  const contents = await script(binary, `
    if [[ $1 == --version ]]; then echo "fast-gate 0.1.63"; exit; fi
    [[ $1 == queue ]]
    if [[ $2 == --json ]]; then cat "$FG_FIXTURE/queue.json"; exit; fi
    [[ $2 == exec && $4 == --run ]]
    case "$FG_PIN_SCENARIO" in
      refuse)
        echo '{"exit_code":2,"diagnostics":[{"rendered":"the ask cannot fit"}]}'
        exit 2 ;;
      crash) exit 70 ;;
      not-run)
        printf '{"exit_code":130,"exec":{"run":"%s","ended":"not-run","exit_code":null}}\\n' "$5"
        exit 130 ;;
      false-pass)
        printf '{"exit_code":0,"exec":{"run":"%s","ended":"exited","exit_code":0}}\\n' "$5"
        exit 0 ;;
      live-output)
        output_dir="$FASTGATE_HOME/queue/v1/output"
        output="$output_dir/$5+fixture.log"
        mkdir -p -- "$output_dir"
        touch "$FG_FIXTURE/.local/state/fast-gate-dev/pending/$5/payload-start"
        printf 'first output\\n' > "$output"
        until [[ -e $FG_FIXTURE/release ]]; do sleep .05; done
        printf 'last output\\n' >> "$output"
        jq -n --arg run "$5" --arg output "$output" \
          '{exit_code:0,exec:{run:$run,ended:"exited",exit_code:0,output:$output}}' ;;
      gate-retired|gate-green)
        run=$5
        output_dir="$FASTGATE_HOME/queue/v1/output"
        mkdir -p -- "$output_dir"
        output="$output_dir/$run+fixture.log"
        while [[ $1 != -- ]]; do shift; done; shift
        "$@" > "$output" 2>&1
        if [[ $FG_PIN_SCENARIO == gate-retired ]]; then
          jq -n --arg run "$run" --arg output "$output" \
            '{exit_code:3,exec:{run:$run,ended:"retired",exit_code:null,output:$output}}'
          exit 3
        fi
        jq -n --arg run "$run" --arg output "$output" \
          '{exit_code:0,exec:{run:$run,ended:"exited",exit_code:0,output:$output}}' ;;
      wait)
        trap 'exit 130' INT
        printf '%s\\n' "$5" > "$FG_FIXTURE/waiting"
        while :; do sleep 1; done ;;
      *) exit 99 ;;
    esac
  `);
  const digest = createHash("sha256").update(contents).digest("hex");
  await writeFile(join(pin, "source"), `0.1.63 ${commit} ${digest}\n`, { mode: 0o600 });
  return { home, tools, state, gateLock, fullLock, binary };
}

function spawn(fixture: Fixture, args: string[], scenario = "", cwd = root) {
  return Bun.spawn(args, {
    cwd,
    env: {
      ...fixtureEnv(),
      PATH: `${fixture.tools}:${process.env.PATH}`,
      FG_FIXTURE: fixture.home,
      FG_PIN_SCENARIO: scenario,
      FASTGATE_HOME: join(fixture.home, "fastgate"),
      WORKTREE_ONLY: "0",
      GATE_LOCK_FILE: fixture.gateLock,
      TEST_MEMORY: "256M",
      CARGO_BUILD_JOBS: "1",
    },
    stdout: "pipe",
    stderr: "pipe",
  });
}

async function outcome(child: ReturnType<typeof spawn>) {
  const [out, err, code] = await Promise.all([
    new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited,
  ]);
  return { out, err, code };
}

function tryTrial(fixture: Fixture, scenario: string, command: string[] = []) {
  return spawn(fixture, [...command, ctl, "gate-queue", "trial", key, "1", "256", "--", "false"], scenario);
}

async function withFixture(run: (fixture: Fixture) => Promise<void>) {
  const fixture = await createFixture();
  try {
    await run(fixture);
  } finally {
    await rm(fixture.home, { recursive: true, force: true });
  }
}

async function waitForMarker(path: string) {
  const deadline = performance.now() + 5_000;
  while (!await access(path).then(() => true, () => false)) {
    if (performance.now() >= deadline) throw new Error(`timed out waiting for ${path}`);
    await Bun.sleep(10);
  }
}

test("plain ctl test respects the pending-run fence", () => withFixture(async (fixture) => {
  await mkdir(join(fixture.state, "pending", "ctl-Abc01234"));
  const result = await outcome(spawn(fixture, [ctl, "test", "fast-gate"]));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("ctl-Abc01234 has unsettled evidence");
  expect(await access(join(fixture.home, "cargo-ran")).then(() => true, () => false)).toBe(false);
}));

test("plain ctl refuses an ancestor's flock -o without waiting on itself", () => withFixture(async (fixture) => {
  const result = await outcome(spawn(fixture, [
    "timeout", "5s", "flock", "-o", fixture.fullLock, ctl, "test", "fast-gate",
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
      "timeout", "5s", "flock", flags, "-o", lock, ctl, "gate-queue", "activate", key, "1", "256",
    ]));
    expect(result.code, result.err).toBe(3);
    expect(result.err).toContain(message);
    expect(await access(join(fixture.state, "active")).then(() => true, () => false)).toBe(false);
  }
}));

test("plain ctl keeps its exclusive mode lock until its legacy worker exits", () => withFixture(async (fixture) => {
  const job = outcome(spawn(fixture, ["timeout", "15s", ctl, "test", "fast-gate"], "hold-legacy"));
  const repo = await fixtureCheckout(root, join(fixture.home, "checkout"));
  const activate = () => outcome(spawn(fixture, [join(repo, "ctl"), "gate-queue", "activate", key, "1", "256"], "", repo));
  try {
    await waitForMarker(join(fixture.home, "cargo-ran"));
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
  const rollback = await outcome(spawn(fixture, [ctl, "gate-queue", "deactivate"]));
  expect(rollback.code, rollback.err).toBe(0);
  expect(await access(join(fixture.state, "active")).then(() => true, () => false)).toBe(false);
}), 20_000);

test("activation names every occupied slot below the receipt floor, even when it is idle", () => withFixture(async (fixture) => {
  const repo = await fixtureCheckout(root, join(fixture.home, "checkout"));
  const pool = join(repo, ".worktrees");
  await mkdir(pool);
  fixtureGit(repo, "worktree", "add", "--quiet", "-b", "parked", join(pool, "slot-2"), activationFloor + "^");
  fixtureGit(repo, "worktree", "add", "--quiet", "-b", "older", join(pool, "slot-11"), activationFloor + "^");
  fixtureGit(repo, "worktree", "add", "--quiet", "-b", "updated", join(pool, "slot-3"), activationFloor);
  fixtureGit(repo, "worktree", "add", "--quiet", "--detach", join(pool, "slot-4"), activationFloor + "^");
  const activate = () => outcome(spawn(fixture, [join(repo, "ctl"), "gate-queue", "activate", key, "1", "256"], "", repo));
  const blocked = await activate();
  expect(blocked.code, blocked.err).toBe(3);
  expect(blocked.err).toContain(activationFloor.slice(0, 8));
  expect(blocked.err).toContain("slot-2 (parked)");
  expect(blocked.err).toContain("slot-11 (older)");
  expect(blocked.err).not.toContain("slot-3");
  expect(blocked.err).not.toContain("slot-4");
  expect(await access(join(fixture.state, "active")).then(() => true, () => false)).toBe(false);
  fixtureGit(join(pool, "slot-2"), "merge", "--ff-only", activationFloor);
  fixtureGit(join(pool, "slot-11"), "merge", "--ff-only", activationFloor);
  const enabled = await activate();
  expect(enabled.code, enabled.err).toBe(0);
}), 20_000);

test("a refused queued gate cannot cache the green ladder it ran", () => withFixture(async (fixture) => {
  const repo = await fixtureCheckout(root, join(fixture.home, "checkout"));
  const hooks = join(repo, "scripts", "gate");
  for (const rung of ["lint", "typecheck", "test", "check"]) {
    await writeFile(join(hooks, rung + ".sh"), `printf '%s\\n' ${rung} >> "$FG_FIXTURE/ran"\n`);
  }
  await appendFile(join(hooks, "_queue.sh"), "\nfg_queue_verify_inner() { :; }\n");
  await writeFile(join(hooks, "queue-enter.sh"), [
    'export FG_CTL_QUEUE_SESSION="$1"',
    ': > "$1/payload-start"',
    'shift 7',
    'exec "$@"',
    '',
  ].join("\n"));
  const gate = (scenario: string) => outcome(spawn(fixture, [
    join(repo, "ctl"), "gate-queue", "trial", key, "1", "256", "--", "./ctl", "gate", "--all",
  ], scenario, repo));
  const refused = await gate("gate-retired");
  expect(refused.code, refused.err).toBe(3);
  expect(refused.out).toContain("gate --all green");
  const cache = join(repo, ".git", "ctl-gate-green");
  expect(await readdir(cache).catch(() => [])).toEqual([]);
  const green = await gate("gate-green");
  expect(green.code, green.out + green.err).toBe(0);
  expect(await readFile(join(fixture.home, "ran"), "utf8")).toBe("lint\ntypecheck\ntest\ncheck\n".repeat(2));
  expect(await readdir(cache)).toHaveLength(5);
  const reuse = await outcome(spawn(fixture, [join(repo, "ctl"), "gate", "--all"], "", repo));
  expect(reuse.out).toContain("already green on this tree");
}), 20_000);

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
    await waitForMarker(join(fixture.home, "waiting"));
    process.kill(-child.pid, "SIGINT");
    const interrupted = await result;
    expect(interrupted.code, interrupted.err).toBe(130);
    await checkNeverLaunched(fixture, 130);
  } finally {
    if (child.exitCode === null) process.kill(-child.pid, "SIGKILL");
    await result;
  }
}), 10_000);

test("queued output arrives before exit and the receipt relay only emits the remaining bytes", () => withFixture(async (fixture) => {
  const child = tryTrial(fixture, "live-output", ["timeout", "10s"]);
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
}), 15_000);

test("settle rejects live, started or unreadable evidence before archiving a missing report", () => withFixture(async (fixture) => {
  const id = "ctl-Abc01234";
  const session = join(fixture.state, "pending", id);
  const started = join(session, "payload-start");
  const units = join(fixture.home, "units");
  const queue = join(fixture.home, "queue.json");
  await mkdir(session, { mode: 0o700 });
  await writeFile(join(session, "request"), `${root}\n${fixture.binary}\n`, { mode: 0o600 });
  await writeFile(join(session, "exec.json"), "", { mode: 0o600 });
  await writeFile(join(session, "pin-exit"), "2\n", { mode: 0o600 });
  const settle = () => outcome(spawn(fixture, [ctl, "gate-queue", "settle", "--not-launched", id]));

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

test("the launcher records refusals before a payload reaches the scope check", () => withFixture(async (fixture) => {
  const result = await outcome(spawn(fixture, [
    "bash", "scripts/gate/queue-enter.sh", fixture.home, "/wrong/path", "268435456", "1", "1", "1", "--", "false",
  ]));
  expect(result.code, result.err).toBe(3);
  expect(result.err).toContain("not in its registered checkout");
  expect(await readFile(join(fixture.home, "scope-refused"), "utf8")).toBe("");
  expect(await access(join(fixture.home, "payload-start")).then(() => true, () => false)).toBe(false);
}));
