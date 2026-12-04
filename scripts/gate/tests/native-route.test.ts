import { expect, test } from "bun:test";
import { access, cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fixtureGit } from "./fixture-env";
import { bash, root } from "./fixture-shell";
import { key, outcome, spawn, withFixture, type Fixture } from "./rollout-fixture";

async function workerTest(fixture: Fixture, args: readonly string[], scenario = "worker-test") {
  const main = join(fixture.home, "main");
  const worker = join(fixture.home, "worker");
  await mkdir(main);
  fixtureGit(main, "init", "-q", "-b", "main", "--object-format=sha1");
  fixtureGit(main, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
    "-c", "commit.gpgsign=false", "commit", "-qm", "base", "--allow-empty");
  fixtureGit(main, "worktree", "add", "-qb", "worker", worker);
  await cp(join(root, "ctl"), join(worker, "ctl"));
  await cp(join(root, "scripts"), join(worker, "scripts"), { recursive: true });
  await mkdir(join(worker, "apps/fastgate"), { recursive: true });
  await mkdir(join(worker, "tools/parity"), { recursive: true });
  await writeFile(join(worker, "fastgate.toml"), "");
  await writeFile(join(fixture.state, "active"), `${key} 1 256\n`, { mode: 0o600 });
  const command = ["env", "-u", "CARGO_BUILD_JOBS", "-u", "TEST_BUILD_JOBS", join(worker, "ctl"), ...args];
  return outcome(spawn(fixture, command, scenario, worker));
}

for (const [args, selected] of [
  [["test"], true],
  [["test", "fastgate"], true],
  [["test", "--all"], false],
  [["gate", "test"], false],
] as const) {
  test(`ctl ${args.join(" ")} selects the expected native test suite`, () => withFixture(async (fixture) => {
    const result = await workerTest(fixture, args);
    expect(result.code, result.out + result.err).toBe(0);
    const passed = (await readFile(join(fixture.home, "native-args"), "utf8")).split("\n");
    if (selected) {
      expect(passed).toContain("--test-presubmit");
      expect(passed).toContain("--no-cache");
      expect(passed[passed.indexOf("--test-presubmit") + 1]).toMatch(/^[a-f0-9]{40}$/);
      expect(passed[passed.indexOf("--test-target") + 1]).toBe("fastgate");
      expect(passed.filter((word) => word === "--require-test-target")).toHaveLength(1);
    } else {
      expect(passed).toContain("--test-all");
      expect(passed).not.toContain("--test-presubmit");
      expect(passed.filter((word) => word === "--require-test-target")).toHaveLength(3);
    }
  }, "fastgate"));
}

test("an older pin enters compatibility before launching worker presubmit", () => withFixture(async (fixture) => {
  const result = await workerTest(fixture, ["test", "fastgate"], "worker-test-old-pin");
  expect(result.err).toContain("CTL will run without cache");
  await expect(access(join(fixture.home, "native-args"))).rejects.toThrow();
  expect(await readFile(join(fixture.home, "pin-args"), "utf8")).toContain("exec\n");
}, "fastgate"));

test("a launched worker presubmit refusal owns the verdict", () => withFixture(async (fixture) => {
  const result = await workerTest(fixture, ["test", "fastgate"], "worker-test-refused");
  expect(result.code, result.out + result.err).toBe(3);
  expect(await readFile(join(fixture.home, "native-args"), "utf8")).toContain("--test-presubmit\n");
  await expect(access(join(fixture.home, "pin-args"))).rejects.toThrow();
}, "fastgate"));

test("native payloads verify the hard-capped lease ancestor of the target scope", async () => {
  const result = await bash(`
    source scripts/gate/_queue-scope.sh
    fg_queue_cgroup() {
      printf '%s\\n' /app-queued.slice/app-queued-test.slice/case.scope
    }
    fg_queue_limit_matches() { [[ $1 == /app-queued.slice && $2 == 536870912 ]]; }
    fg_queue_unit_claim() { printf 'fast-gate launch ctl-fixture+owned.ack\\n'; }
    fg_queue_payload_slice ctl-fixture 536870912
    ! fg_queue_payload_slice ctl-peer 536870912
    ! fg_queue_payload_slice ctl-fixture 1073741824
  `);
  expect(result.code, result.stderr).toBe(0);
  expect(result.stdout).toBe("/app-queued.slice\n");
});

test("CTL's native handoff leaves the checkout lock for the verified pin", async () => {
  const scratch = await mkdtemp(join(root, "logs", "native-handoff-"));
  try {
    const result = await bash(`
      export FG_LOCK_FIXTURE="$1/checkout.lock" GATE_REUSE=1
      unset GATE_NATIVE FG_CTL_QUEUE_SESSION FG_CTL_LEGACY GATE_LID TEST_MEMORY CTL_MERGE
      fake_pin() {
        if [[ $2 == --help ]]; then echo --max-threads --max-memory --test-all --no-cache; return; fi
        [[ $* == *"--max-threads 4 --max-memory 8192MiB --all" ]]
        [[ -n $FG_CTL_FENCE_COPIES && $(umask) == 0077 ]] || return 1
        (
          fg_queue_close_fence_copies "$FG_CTL_FENCE_COPIES" || exit 1
          [[ ! -L /proc/$BASHPID/fd/$mode_fd && ! -L /proc/$BASHPID/fd/$FG_QUEUE_HEAVY_FD &&
            ! -L /proc/$BASHPID/fd/$GATE_LOCK_FD ]] || exit 1
          ! flock -nx "$fence_root/mode.lock" true
        ) || return 1
        flock -n -x "$FG_LOCK_FIXTURE" -c true
      }
      source scripts/gate/_queue.sh
      source scripts/gate/_queue-pin.sh
      source scripts/gate/_queue-native.sh
      fg_queue_state() { printf '%s\\n' "$fence_root/pin-state"; }
      fg_queue_has_active() { :; }
      fg_queue_admission_take() { exec {mode_fd}>"$fence_root/mode.lock"; flock -s "$mode_fd"; }
      fg_queue_active_pin() { FG_QUEUE_BINARY=fake_pin FG_QUEUE_PROFILE_WIDTH=4 FG_QUEUE_PROFILE_MEMORY=8192; }
      gate_checkout_busy_take() { exec {checkout_fd}>"$FG_LOCK_FIXTURE"; flock -s "$checkout_fd"; }
      fg_queue_legacy_fence() {
        exec {FG_QUEUE_HEAVY_FD}>"$fence_root/heavy.lock" {GATE_LOCK_FD}>"$fence_root/gate.lock"
        flock -s "$FG_QUEUE_HEAVY_FD"
        flock -s "$GATE_LOCK_FD"
      }
      fg_queue_refuse_outer_lock() { :; }
      activate_tools() { :; }
      test_allowed_cores() { echo 0-3; }
      test_core_count() { echo 4; }
      fg_gate_go_fixture() { echo "unexpected random fixture cache" >&2; exit 9; }
      CTL_ROOT=$PWD
      fence_root=$1
      fg_gate_native_ladder --all
    `, [scratch]);
    expect(result.code, result.stderr).toBe(0);
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
});

for (const activationFails of [false, true]) {
  test(`native tests use the checkout toolchain, with activation failure ${activationFails}`, async () => {
    const result = await bash(`
    source scripts/common/_tools.sh
    source scripts/gate/_queue.sh
    source scripts/gate/_queue-native.sh
    export CTL_ROOT=$PWD GATE_NATIVE=1 GATE_REUSE=1
    unset CTL_TOOLS_ACTIVE_ROOT FG_CTL_QUEUE_SESSION FG_CTL_LEGACY GATE_LID TEST_MEMORY
    fixture=$(mktemp -d "$CTL_ROOT/logs/native-tools.XXXXXXXX")
    trap 'rm -rf -- "$fixture"' EXIT
    export FG_TOOLS_FIXTURE="$fixture" FG_ACTIVATION_FAILS=$1 PATH="$fixture/shims:/usr/bin:/bin"
    mkdir "$fixture/shims" "$fixture/resolved" "$fixture/foreign" "$fixture/home"
    cat > "$fixture/shims/mise" <<'SH'
#!/bin/bash
if [[ \${0##*/} == mise && $PWD -ef $CTL_ROOT && $* == 'env -s bash' ]]; then
  [[ $FG_ACTIVATION_FAILS != true ]] || exit 9
  printf 'export PATH=%q\\n' "$FG_TOOLS_FIXTURE/resolved:$PATH"
else
  printf 'mise shim called from %s\\n' "$PWD" >&2
  exit 9
fi
SH
    cat > "$fixture/resolved/go" <<'SH'
#!/bin/bash
[[ $PWD -ef $FG_TOOLS_FIXTURE/foreign && $HOME -ef $FG_TOOLS_FIXTURE/home ]] || exit 9
printf '%s\\n' 'checkout Go'
SH
    cat > "$fixture/pin" <<'SH'
#!/bin/bash
if [[ $2 == --help ]]; then echo --max-threads --max-memory --test-target --test-all --no-cache; exit; fi
[[ $* == *'--test-target fastgate' ]] || exit 9
cd "$FG_TOOLS_FIXTURE/foreign" || exit 9
HOME="$FG_TOOLS_FIXTURE/home" go version
SH
    chmod +x "$fixture/shims/mise" "$fixture/resolved/go" "$fixture/pin"
    ln -s mise "$fixture/shims/go"
    fg_queue_open_state() { :; }
    fg_queue_refuse_outer_lock() { :; }
    err() { printf '%s\\n' "$*" >&2; }
    fg_queue_admission_take() { exec {mode_fd}>"$fixture/mode"; flock -s "$mode_fd"; }
    fg_gate_native_pin() { FG_QUEUE_BINARY="$fixture/pin" FG_QUEUE_PROFILE_WIDTH=4 FG_QUEUE_PROFILE_MEMORY=8192; }
    fg_queue_legacy_fence() {
      exec {FG_QUEUE_HEAVY_FD}>"$fixture/heavy" {GATE_LOCK_FD}>"$fixture/gate"
      flock -s "$FG_QUEUE_HEAVY_FD"
      flock -s "$GATE_LOCK_FD"
    }
    test_allowed_cores() { echo 0-3; }
    test_core_count() { echo 4; }
    fg_gate_native_ladder --test-target fastgate
    `, [String(activationFails)]);
    expect(result.code, result.stdout + result.stderr).toBe(activationFails ? 3 : 0);
    expect(result.stdout).toBe(activationFails ? "" : "checkout Go\n");
    if (activationFails) expect(result.stderr).toContain("mise activation failed");
  });
}

for (const [verdict, live, expected] of [
  [1, false, 1],
  [3, false, 3],
  [3, true, 3],
] as const) {
  test(`the native route keeps verdict ${verdict} with live work ${live}`, async () => {
    const result = await bash(`
      source scripts/gate/_queue-native.sh
      warn() { printf '%s\\n' "$*" >&2; }
      say() { :; }
      source scripts/gate/_queue.sh
      unset FG_CTL_QUEUE_SESSION FG_CTL_LEGACY GATE_LID TEST_MEMORY
      export GATE_NATIVE=1 GATE_REUSE=1 CTL_MERGE=1
      CTL_ROOT=$PWD fixture_verdict=$1 live=$2
      fg_queue_open_state() { :; }
      fg_queue_has_active() { :; }
      fg_queue_refuse_outer_lock() { :; }
      scratch=$(mktemp -d "$CTL_ROOT/logs/native-verdict.XXXXXXXX")
      trap 'rm -rf -- "$scratch"' EXIT
      fg_queue_admission_take() { exec {mode_fd}>"$scratch/mode"; flock -s "$mode_fd"; }
      fg_queue_active_pin() { FG_QUEUE_BINARY=fake_pin FG_QUEUE_PROFILE_WIDTH=4 FG_QUEUE_PROFILE_MEMORY=8192; }
      fg_queue_legacy_fence() {
        exec {FG_QUEUE_HEAVY_FD}>"$scratch/heavy" {GATE_LOCK_FD}>"$scratch/gate"
        flock -s "$FG_QUEUE_HEAVY_FD"
        flock -s "$GATE_LOCK_FD"
      }
      test_allowed_cores() { echo 0-3; }
      test_core_count() { echo 4; }
      activate_tools() { :; }
      fg_gate_go_fixture() { "$@"; }
      fake_pin() {
        if [[ $2 == --help ]]; then echo --max-threads --max-memory --test-target --test-all --no-cache; return; fi
        [[ $* == *" --delta main" ]] || exit 9
        return "$fixture_verdict"
      }
      fg_gate_native_retired() { echo "the completed native route considered a replay" >&2; exit 9; }
      fg_gate_native_ladder --delta main
    `, [String(verdict), String(live)]);
    expect(result.code, result.stdout + result.stderr).toBe(expected);
  });
}

for (const [help, requested, expected] of [
  ["--max-threads --max-memory", "1", 125],
  ["--max-threads --max-memory", "0", 125],
  ["--max-threads --max-memory --test-all --no-cache", "0", 0],
  ["--max-threads --max-memory --test-all", "1", 125],
  ["--max-threads --max-memory --test-target", "1", 125],
  ["--max-threads --max-memory --test-target --test-all --no-cache", "1", 0],
] as const) {
  test(`the staged native pin must advertise the requested features: ${help}, reuse=${requested}`, async () => {
    const result = await bash(`
      source scripts/gate/_queue-native.sh
      unset FG_CTL_QUEUE_SESSION FG_CTL_LEGACY GATE_LID CTL_MERGE
      export GATE_NATIVE=1 GATE_REUSE=$2
      FG_CTL_NATIVE_TRIAL_PIN=pin FG_CTL_NATIVE_TRIAL_WIDTH=8 FG_CTL_NATIVE_TRIAL_MEMORY=8192
      fixture_help=$1
      fg_queue_open_state() { :; }
      fg_queue_refuse_outer_lock() { :; }
      fg_queue_admission_take() { :; }
      fg_queue_active_pin() { exit 99; }
      fg_queue_profile() {
        [[ $* == "pin 8 8192" ]] || exit 9
        FG_QUEUE_BINARY=fake_pin FG_QUEUE_PROFILE_WIDTH=$2 FG_QUEUE_PROFILE_MEMORY=$3
      }
      fake_pin() { printf '%s\\n' "$fixture_help"; }
      fg_gate_native_execute() { shift; printf '%s %s %s\\n' "$FG_QUEUE_PROFILE_WIDTH" "$FG_QUEUE_PROFILE_MEMORY" "$*"; }
      if [[ $GATE_REUSE == 0 ]]; then fg_gate_native_ladder --all
      else fg_gate_native_ladder --test-target fastgate; fi
    `, [help, requested]);
    expect(result.code, result.stdout + result.stderr).toBe(expected);
    if (expected === 0) {
      const args = requested === "0" ? "--all --no-cache" : "--test-target fastgate";
      expect(result.stdout).toBe(`8 8192 ${args}\n`);
    } else {
      expect(result.stdout).toBe("");
    }
  });
}

async function pathFastgate(fixture: Fixture, help: number) {
  await writeFile(join(fixture.tools, "fastgate"),
    `#!/bin/bash\nprintf '%s\\n' "$*" >> "$FG_FIXTURE/path-fastgate"\nexit ${help}\n`,
    { mode: 0o700 });
}

test("ctl merge execs the verified active pin even when PATH fastgate has no land", () => withFixture(async (fixture) => {
  await pathFastgate(fixture, 2);
  await writeFile(join(fixture.state, "active"), `${key} 8 8192\n`, { mode: 0o600 });
  const result = await outcome(spawn(fixture,
    [fixture.ctl, "merge", "feature", "--wait", "--minor=fastgate"], "merge-capable"));
  expect(result.code, result.out + result.err).toBe(3);
  expect(await readFile(join(fixture.home, "land-args"), "utf8"))
    .toBe("land\n--wait\n--minor=fastgate\n--\nfeature\n");
  await expect(access(join(fixture.home, "path-fastgate"))).rejects.toThrow();
  expect(result.out).not.toContain("using the synchronous merge");
}, "fastgate"));

for (const mode of ["no active pin", "incapable pin", "staged trial"]) {
  test(`ctl merge uses the synchronous route with ${mode}`, () => withFixture(async (fixture) => {
    await pathFastgate(fixture, 0);
    if (mode !== "no active pin") {
      await writeFile(join(fixture.state, "active"), `${key} 8 8192\n`, { mode: 0o600 });
    }
    const trial = mode === "staged trial"
      ? ["env", `FG_CTL_NATIVE_TRIAL_PIN=${key}`, "FG_CTL_NATIVE_TRIAL_WIDTH=8", "FG_CTL_NATIVE_TRIAL_MEMORY=8192"]
      : [];
    const result = await outcome(spawn(fixture, [...trial, fixture.ctl, "merge", "missing-feature"],
      mode === "incapable pin" ? "merge-incapable" : "merge-capable"));
    expect(result.code, result.out + result.err).toBe(1);
    expect(result.out).toContain("using the synchronous merge");
    expect(result.err).toContain("no branch missing-feature");
    await expect(access(join(fixture.home, "path-fastgate"))).rejects.toThrow();
    await expect(access(join(fixture.home, "land-args"))).rejects.toThrow();
  }, "fastgate"));
}

for (const [record, scenario, message] of [
  ["invalid", "merge-capable", "the active pin is unavailable"],
  [`${key} 8 8192`, "merge-probe-failed", "cannot verify landing support"],
]) {
  test(`ctl merge refuses before the synchronous route when ${message}`, () => withFixture(async (fixture) => {
    await pathFastgate(fixture, 2);
    await writeFile(join(fixture.state, "active"), `${record}\n`, { mode: 0o600 });
    const result = await outcome(spawn(fixture, [fixture.ctl, "merge", "missing-feature"], scenario));
    expect(result.code, result.out + result.err).toBe(3);
    expect(result.err).toContain(message);
    expect(result.out).not.toContain("using the synchronous merge");
    await expect(access(join(fixture.home, "path-fastgate"))).rejects.toThrow();
  }, "fastgate"));
}

test("a staged trial hands ctl merge the pin and grant without an outer lease even on compatibility", async () => {
  const scratch = await mkdtemp(join(root, "logs", "staged-merge-"));
  try {
    await writeFile(join(scratch, "ctl"), `#!/bin/bash
set -eu
[[ -z \${FG_CTL_QUEUE_SESSION:-} ]]
[[ ! -e /proc/self/fd/$fixture_mode_fd ]]
printf '%s %s %s %s\\n' "$FG_CTL_NATIVE_TRIAL_PIN" "$FG_CTL_NATIVE_TRIAL_WIDTH" "$FG_CTL_NATIVE_TRIAL_MEMORY" "$*"
`, { mode: 0o700 });
    const result = await bash(`
      source scripts/gate/_queue-native.sh
      cd "$1"
      CTL_ROOT=$PWD GATE_NATIVE=0
      unset FG_CTL_QUEUE_SESSION
      exec {mode_fd}>mode.lock
      export fixture_mode_fd=$mode_fd
      fg_queue_trial_native fixture-pin 8 8192 -- ./ctl merge fixture-branch
      exit 9
    `, [scratch]);
    expect(result.code, result.stdout + result.stderr).toBe(0);
    expect(result.stdout).toBe("fixture-pin 8 8192 merge fixture-branch\n");
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
});

for (const [setting, code, said] of [
  ["0", 125, ""],
  ["yes", 1, "GATE_NATIVE wants 0 or 1 (got: yes)\n"],
] as const) {
  test(`a capable active pin keeps the CTL ladder when GATE_NATIVE is ${setting}`, async () => {
    const result = await bash(`
      unset FG_CTL_QUEUE_SESSION FG_CTL_LEGACY GATE_LID TEST_MEMORY GATE_NATIVE
      [[ $1 == unset ]] || export GATE_NATIVE=$1
      source scripts/gate/_queue-native.sh
      die() { printf '%s\\n' "$*" >&2; exit 1; }
      touched() { echo "touched $1"; exit 9; }
      fake_pin() { touched pin; }
      fg_queue_open_state() { touched state; }
      fg_queue_has_active() { touched active; }
      fg_queue_refuse_outer_lock() { touched lock; }
      fg_queue_admission_take() { touched admission; }
      fg_queue_active_pin() { FG_QUEUE_BINARY=fake_pin FG_QUEUE_PROFILE_WIDTH=4 FG_QUEUE_PROFILE_MEMORY=8192; }
      fg_queue_legacy_fence() { touched fence; }
      rc=0
      fg_gate_native_ladder --all || rc=$?
      exit "$rc"
    `, [setting]);
    expect(result.code, result.stdout + result.stderr).toBe(code);
    expect(result.stdout).toBe("");
    expect(result.stderr).toBe(said);
  });
}

test("a compatibility fallback disables legacy cache even when the caller requested it", async () => {
  const result = await bash(`
    source scripts/gate/_queue.sh
    source scripts/gate/_queue-native.sh
    unset FG_CTL_QUEUE_SESSION FG_CTL_LEGACY GATE_LID CTL_MERGE
    GATE_NATIVE=1 GATE_REUSE=1 TEST_RESULTS_CACHE=1
    warn() { printf '%s\\n' "$*"; }
    fg_gate_cache_requested
    fg_gate_native_fallback
    [[ $GATE_REUSE == 0 ]] && ! fg_gate_cache_requested
  `);
  expect(result.code, result.stderr).toBe(0);
  expect(result.stdout).toContain("CTL will run without cache");
});

test("a native pin cannot start the CTL ladder without its required-target capability", async () => {
  const result = await bash(`
    source scripts/gate/_queue-native.sh
    unset FG_CTL_QUEUE_SESSION FG_CTL_LEGACY GATE_LID CTL_MERGE
    export GATE_NATIVE=1 GATE_REUSE=0
    fg_queue_open_state() { :; }
    fg_queue_refuse_outer_lock() { :; }
    fg_queue_admission_take() { :; }
    fg_gate_native_pin() { FG_QUEUE_BINARY=fake_pin; }
    fake_pin() { echo --max-threads --max-memory --test-all --no-cache --require-check-hook; }
    fg_gate_native_execute() { exit 9; }
    fg_gate_native_ladder --all --require-test-target parity
  `);
  expect(result.code, result.stdout + result.stderr).toBe(125);
});
