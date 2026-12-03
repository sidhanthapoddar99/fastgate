import { expect, test } from "bun:test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../../..");

async function bash(body: string, args: string[] = []) {
  const process = Bun.spawn(["bash", "-eu", "-c", body, "fixture", ...args], {
    cwd: root,
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr, code] = await Promise.all([
    new Response(process.stdout).text(),
    new Response(process.stderr).text(),
    process.exited,
  ]);
  return { stdout, stderr, code };
}

async function withLandingHistory(body: string) {
  const repository = await mkdtemp(join(tmpdir(), "fg-gate-landing-"));
  try {
    return await bash(`
      set -o pipefail
      source scripts/gate/_queue.sh
      source scripts/gate/_queue-pin-source.sh
      cd "$1"
      unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR
      git init --quiet --initial-branch=main --template=
      git config user.name 'Pin fixture'
      git config user.email 'pin@example.test'
      git config commit.gpgsign false
      git config core.hooksPath /dev/null
      git config core.logAllRefUpdates true
      git config merge.ff true
      mkdir -p apps/fastgate
      version() {
        printf '[workspace.package]\nversion = "%s"\n' "$1" > apps/fastgate/Cargo.toml
      }
      commit() {
        git add -A
        git commit --quiet --allow-empty -m "$1"
      }
      refuse_pin() {
        local status=0
        (fg_queue_landed_version "$1") || status=$?
        [[ $status == 3 ]]
      }
      version 0.1.89
      commit 'Initial main'
      initial=$(git rev-parse HEAD)
      ${body}
    `, [repository]);
  } finally {
    await rm(repository, { recursive: true, force: true });
  }
}

test("an unlanded red-gate release stays refused after the retry lands", async () => {
  const result = await withLandingHistory(`
    git switch --quiet --create feature
    version 0.1.90
    commit 'Release: fastgate 0.1.89 → 0.1.90'
    unlanded=$(git rev-parse HEAD)
    refuse_pin "$unlanded"
    printf 'fix\n' > feature.txt
    commit 'Fix the red gate'
    git switch --quiet main
    git merge --quiet --ff-only feature
    git merge-base --is-ancestor "$unlanded" main
    refuse_pin "$unlanded"
    fg_queue_landed_version "$(git rev-parse HEAD)"
  `);
  expect(result.code).toBe(0);
  expect(result.stderr.match(/has no record as a landed tip of local main/g)).toHaveLength(2);
  expect(result.stdout).toBe("0.1.90\n");
});

test("a pre-merge release stays refused when main advances before the landing", async () => {
  const result = await withLandingHistory(`
    git switch --quiet --create feature
    version 0.1.90
    commit 'Release: fastgate 0.1.89 → 0.1.90'
    unlanded=$(git rev-parse HEAD)
    git switch --quiet main
    commit 'Base moved while the gate ran'
    git switch --quiet feature
    git merge --quiet --no-edit main
    git switch --quiet main
    git merge --quiet --ff-only feature
    git log --first-parent --format=%H main | grep -Fx "$unlanded" >/dev/null
    refuse_pin "$unlanded"
  `);
  expect(result.code).toBe(0);
  expect(result.stderr).toContain("has no record as a landed tip of local main");
  expect(result.stdout).toBe("");
});

test("a two-parent landing remains pinnable when later main history hides it", async () => {
  const result = await withLandingHistory(`
    git switch --quiet --create feature
    version 0.1.90
    commit 'Release: fastgate 0.1.89 → 0.1.90'
    git switch --quiet main
    commit 'Base advanced'
    git switch --quiet feature
    git merge --quiet --no-edit main
    git switch --quiet main
    git merge --quiet --ff-only feature
    landed=$(git rev-parse HEAD)
    git rev-parse --verify "$landed^2" >/dev/null
    fg_queue_landed_version "$landed"
    git switch --quiet --create later "$initial"
    printf 'later\n' > later.txt
    commit 'Later work'
    git merge --quiet --no-edit main
    git switch --quiet main
    git merge --quiet --ff-only later
    if git log --first-parent --format=%H main | grep -Fx "$landed" >/dev/null; then exit 1; fi
    fg_queue_landed_version "$landed"
  `);
  expect(result.code).toBe(0);
  expect(result.stdout).toBe("0.1.90\n0.1.90\n");
});

test("a hand-raised CLI version can be pinned at main even without a reflog", async () => {
  const result = await withLandingHistory(`
    git switch --quiet --create feature
    version 0.2.0
    commit 'Set the new CLI version by hand'
    landed=$(git rev-parse HEAD)
    git switch --quiet main
    git merge --quiet --ff-only feature
    git reflog expire --expire=all refs/heads/main
    [[ -z $(git reflog show refs/heads/main) ]]
    refuse_pin "$initial"
    fg_queue_landed_version "$landed"
  `);
  expect(result.code).toBe(0);
  expect(result.stdout).toBe("0.2.0\n");
});

test("the verified grant caps already resolved compiler and test settings", async () => {
  const result = await bash(`
    source scripts/common/_test-settings.sh
    CARGO_BUILD_JOBS=12
    test_settings_apply_grant 3 536870912 2 1
    printf '%s %s %s\n' "$CARGO_BUILD_JOBS" "$RUST_TEST_THREADS" "$TEST_MEMORY"
  `);
  expect(result.code).toBe(0);
  expect(result.stdout).toBe("2 1 512M\n");
});

test("a rollback pin reads the workspace path from the landed commit", async () => {
  const result = await withLandingHistory(`
    OLD_PIN_APP=apps/fast-gate
    git mv apps/fastgate "$OLD_PIN_APP"
    commit 'Old workspace'
    old=$(git rev-parse HEAD)
    git mv "$OLD_PIN_APP" apps/fastgate
    version 0.1.90
    commit 'Rename workspace'
    fg_queue_landed_version "$old"
    fg_queue_landed_version "$(git rev-parse HEAD)"
  `);
  expect(result.code, result.stderr).toBe(0);
  expect(result.stdout).toBe("0.1.89\n0.1.90\n");
});

test("legacy refuses unresolved registrations even after the mode holder has gone", async () => {
  const state = await mkdtemp(join(tmpdir(), "fg-gate-fence-"));
  try {
    await mkdir(join(state, "pending", "ctl-unsettled"), { recursive: true });
    const result = await bash(
      `
      source scripts/gate/_queue.sh
      source scripts/gate/_queue-legacy.sh
      FG_QUEUE_STATE=$1
      fg_queue_require_drained
      printf 'admitted\n'
    `,
      [state],
    );
    expect(result.code).toBe(3);
    expect(result.stderr).toContain("run ctl-unsettled has unsettled evidence");
    expect(result.stdout).toBe("");
  } finally {
    await rm(state, { recursive: true, force: true });
  }
});

test("a proved retirement settles only with its unjudged or interrupted exit", async () => {
  const result = await bash(`
    source scripts/gate/_queue.sh
    fg_queue_retired_receipt <(printf '%s' '{"exit_code":3,"exec":{"ended":"retired","exit_code":null}}') 3
    fg_queue_retired_receipt <(printf '%s' '{"exit_code":130,"exec":{"ended":"retired","exit_code":null}}') 130
    if fg_queue_retired_receipt <(printf '%s' '{"exit_code":0,"exec":{"ended":"retired","exit_code":0}}') 0 ||
       fg_queue_retired_receipt <(printf '%s' '{"exit_code":3,"exec":{"ended":"retired"}}') 3 ||
       fg_queue_retired_receipt <(printf '%s' '{"exit_code":3,"exec":{"ended":"unknown","exit_code":null}}') 3; then
      exit 1
    fi
  `);
  expect(result.code).toBe(0);
});

test("binary contents must match the immutable pin record before execution", async () => {
  const state = await mkdtemp(join(tmpdir(), "fg-gate-pin-"));
  try {
    const commit = "a".repeat(40);
    const key = `0.1.50-${commit}`;
    const directory = join(state, "pins", key);
    await mkdir(directory, { mode: 0o700, recursive: true });
    await writeFile(join(directory, "binary"), "#!/bin/sh\necho unexpected-exec\n", { mode: 0o500 });
    await writeFile(join(directory, "source"), `0.1.50 ${commit} ${"0".repeat(64)}\n`, { mode: 0o600 });
    const result = await bash(
      `
      source scripts/gate/_queue-pin.sh
      FG_QUEUE_STATE=$1
      fg_queue_pin "$2"
    `,
      [state, key],
    );
    expect(result.code).toBe(1);
    expect(result.stdout).toBe("");
  } finally {
    await rm(state, { recursive: true, force: true });
  }
});

for (const [name, setting, merge, route, record, jqWorks, code, cached] of [
  ["default", "", "0", "queued", "1", "1", 0, false],
  ["enabled", "1", "0", "queued", "1", "1", 0, true],
  ["landing", "1", "1", "queued", "1", "1", 0, false],
  ["legacy", "1", "0", "legacy", "1", "1", 0, false],
  ["incompatible pin", "1", "0", "queued", "0", "1", 0, false],
  ["unavailable runner configuration", "1", "0", "queued", "1", "0", 0, false],
  ["failed test", "1", "0", "queued", "1", "1", 101, true],
] as const) {
  test(`the results cache preserves Cargo's test route and verdict when ${name}`, async () => {
    const checkout = await mkdtemp(join(tmpdir(), "fg-gate-cache-"));
    try {
      await writeFile(join(checkout, "cargo"), '#!/bin/sh\nprintf "%s\\n" "$@"\nexit "$CACHE_FIXTURE_EXIT"\n', {
        mode: 0o500,
      });
      const result = await bash(
        `
        source scripts/gate/_queue.sh
        source scripts/gate/_queue-pin.sh
        warn() { printf '%s\\n' "$*" >&2; }
        CTL_ROOT=$1
        FG_GATE_ROUTE=$2
        TEST_RESULTS_CACHE=$3
        CTL_MERGE=$4
        FG_CTL_QUEUE_SESSION="$CTL_ROOT/queued"
        export PATH="$CTL_ROOT:$PATH" CACHE_FIXTURE_EXIT="$7" FG_CTL_CACHE_BIN=/unverified
        git init --quiet "$CTL_ROOT"
        mkdir "$FG_CTL_QUEUE_SESSION"
        : > "$CTL_ROOT/.git/ctl-gate.lock"
        chmod 0664 "$CTL_ROOT/.git/ctl-gate.lock"
        printf '%s\\n%s\\n%s\\n' "$CTL_ROOT" "$CTL_ROOT/cargo" "$5" > "$FG_CTL_QUEUE_SESSION/request"
        if [[ $6 == 0 ]]; then jq() { return 1; }; fi
        cd "$CTL_ROOT"
        fg_gate_rust_test fastgate
        `,
        [checkout, route, setting, merge, record, jqWorks, String(code)],
      );
      expect(result.code, result.stderr).toBe(code);
      if (cached) {
        const args = result.stdout.trimEnd().split("\n");
        expect(args).toHaveLength(3);
        const [flag, config, verb] = args;
        expect([flag, verb]).toEqual(["--config", "test"]);
        expect(JSON.parse(config.split(".runner=")[1])).toEqual([
          join(checkout, "cargo"), "__ctl-test-cache", "fastgate", "--",
        ]);
      } else {
        expect(result.stdout).toBe("test\n");
      }
    } finally {
      await rm(checkout, { recursive: true, force: true });
    }
  });
}

test("borrowed queue text cannot stand in for actual cgroup membership", async () => {
  const result = await bash(`
    source scripts/gate/_queue.sh
    source scripts/gate/_queue-scope.sh
    FASTGATE_LEASE=ctl-fixture FASTGATE_LEASE_MEMORY=536870912 FASTGATE_LEASE_THREADS=2
    fg_queue_cgroup() { printf '%s\n' /some-other.slice; }
    fg_queue_scope ctl-fixture 536870912 2
  `);
  expect(result.code).toBe(1);
  expect(result.stdout).toBe("");
});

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
      export FG_LOCK_FIXTURE="$1/checkout.lock" GATE_NATIVE=1
      unset FG_CTL_QUEUE_SESSION FG_CTL_LEGACY GATE_LID TEST_MEMORY
      fake_pin() {
        if [[ $2 == --help ]]; then echo --max-threads --max-memory; return; fi
        [[ $* == *"--max-threads 4 --max-memory 8192MiB --all" ]]
        [[ -n $FG_CTL_FENCE_COPIES ]] || return 1
        (
          fg_queue_close_fence_copies "$FG_CTL_FENCE_COPIES" || exit 1
          [[ ! -L /proc/$BASHPID/fd/$mode_fd && ! -L /proc/$BASHPID/fd/$FG_QUEUE_HEAVY_FD &&
            ! -L /proc/$BASHPID/fd/$GATE_LOCK_FD ]] || exit 1
          ! flock -nx "$fence_root/mode.lock" true
        ) || return 1
        flock -n -x "$FG_LOCK_FIXTURE" -c true
      }
      source scripts/gate/_queue-native.sh
      fg_queue_open_state() { :; }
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
      test_allowed_cores() { echo 0-3; }
      test_core_count() { echo 4; }
      fg_gate_go_fixture() { "$@"; }
      CTL_ROOT=$PWD
      fence_root=$1
      fg_gate_native_ladder --all
    `, [scratch]);
    expect(result.code, result.stderr).toBe(0);
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
});

for (const [setting, code, said] of [
  ["unset", 125, ""],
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

for (const [name, route, source, compatible, cache, merge, pinExit, runner] of [
  ["verified pin", "queued", "active", "1", "0", "0", 0, "pin"],
  ["failed pinned run", "queued", "active", "1", "0", "0", 19, "pin"],
  ["older pin", "queued", "active", "0", "0", "0", 0, "cargo"],
  ["staged trial pin", "queued", "trial", "1", "0", "0", 0, "cargo"],
  ["no pin", "legacy", "active", "0", "0", "0", 0, "cargo"],
  ["available Cargo cache", "queued", "active", "1", "1", "0", 0, "cache"],
  ["a landing", "queued", "active", "1", "1", "1", 0, "pin"],
] as const) {
  test(`the fastgate test rung selects the right runner with ${name}`, async () => {
    const checkout = await mkdtemp(join(tmpdir(), "fg-gate-own-suite-"));
    try {
      const result = await bash(`
        source scripts/gate/_queue.sh
        source scripts/gate/_queue-pin.sh
        warn() { printf '%s\\n' "$*" >&2; }
        die() { printf '%s\\n' "$*" >&2; exit 2; }
        CTL_ROOT=$1 FG_GATE_ROUTE=$2 TEST_RESULTS_CACHE=$5 CTL_MERGE=$6
        commit=bdbe45f17354c09b75c7e51856c931ffb2ef38c4
        git() {
          if [[ $* == 'rev-parse --absolute-git-dir' ]]; then printf '%s\\n' "$CTL_ROOT/.git"; return; fi
          [[ $3 == merge-base && $4 == --is-ancestor && $5 == "$commit" && $6 == "$commit" && $compatible == 1 ]]
        }
        compatible=$4 pin="$CTL_ROOT/pins/0.1.117-$commit/binary"
        FG_CTL_QUEUE_SESSION="$CTL_ROOT/session"
        export CTL_ROOT FASTGATE_LEASE=ctl-fixture FASTGATE_LEASE_THREADS=4 RUST_TEST_THREADS=1 CARGO_BUILD_JOBS=2 PIN_EXIT="$7"
        export FG_CTL_QUEUE_SESSION FG_TEST_RUNTIME="$CTL_ROOT/runtime"
        mkdir -p "$(dirname -- "$pin")" "$FG_CTL_QUEUE_SESSION" "$CTL_ROOT/apps/fastgate" "$CTL_ROOT/.git"
        : > "$CTL_ROOT/.git/ctl-gate.lock"
        printf '%s\\n%s\\n%s\\n%s\\n' "$CTL_ROOT" "$pin" "$TEST_RESULTS_CACHE" "$3" > "$FG_CTL_QUEUE_SESSION/request"
        cat > "$pin" <<'SH'
#!/bin/bash -eu
[[ $1 == run && $2 == --config && $4 == --no-cache && $5 == --no-fail-fast && $6 == fastgate ]] || exit 21
[[ $PWD == "$CTL_ROOT/apps/fastgate" && $FASTGATE_LEASE == ctl-fixture && -d $FG_TEST_GO_CACHE ]] || exit 22
[[ $(dirname "$3") == "$CTL_ROOT" ]] || exit 23
cp -- "$3" "$CTL_ROOT/config-used"
printf '%s\\n' "$3" > "$CTL_ROOT/config-path"
printf 'pin\\n'
exit "$PIN_EXIT"
SH
        chmod 700 "$pin"
        cat > "$CTL_ROOT/cargo" <<'SH'
#!/bin/bash -eu
[[ -z \${FASTGATE_LEASE:-} ]] || exit 25
if [[ $# == 3 && $1 == --config && $2 == *'__ctl-test-cache'* && $3 == test ]]; then
  printf 'cache\\n'
else
  [[ $# == 1 && $1 == test ]] || exit 25
  printf 'test\\n'
fi
SH
        chmod 700 "$CTL_ROOT/cargo"
        export PATH="$CTL_ROOT:$PATH"
        if [[ $FG_GATE_ROUTE == legacy ]]; then unset FASTGATE_LEASE FG_CTL_QUEUE_SESSION; fi
        cd "$CTL_ROOT/apps/fastgate"
        code=0
        fg_gate_rust_test fastgate || code=$?
        if [[ -f "$CTL_ROOT/config-path" ]]; then
          [[ ! -e $(cat "$CTL_ROOT/config-path") ]] || exit 24
          cat "$CTL_ROOT/config-used"
        fi
        exit "$code"
      `, [checkout, route, source, compatible, cache, merge, String(pinExit)]);
      expect(result.code, result.stderr).toBe(pinExit);
      if (runner === "pin") {
        expect(result.stdout).toStartWith("pin\n");
        expect(result.stdout).toContain('rust-runner = "fastgate"');
        expect(result.stdout).toContain("threads = 1");
        expect(result.stdout).toContain('CARGO_BUILD_JOBS = "2"');
        expect(result.stdout).toContain('cwd = "apps/fastgate"');
        expect(result.stdout).toContain('manifest = "apps/fastgate/Cargo.toml"');
        expect(result.stdout).not.toContain("tests = true");
      } else if (runner === "cache") {
        expect(result.stdout).toBe("cache\n");
      } else {
        expect(result.stdout).toBe("test\n");
        expect(result.stderr.trim().split("\n")).toHaveLength(1);
        expect(result.stderr).toContain("Running cargo test.");
      }
    } finally {
      await rm(checkout, { recursive: true, force: true });
    }
  });
}

test("plain fastgate tests get distinct Go fixture caches that retire on exit", async () => {
  const checkout = await mkdtemp(join(tmpdir(), "fg-gate-go-cache-"));
  try {
    const result = await bash(`
      source scripts/gate/_queue.sh
      warn() { :; }
      CTL_ROOT=$1
      FG_GATE_ROUTE=legacy
      FG_TEST_RUNTIME="$CTL_ROOT/runtime"
      TEST_RESULTS_CACHE=0
      mkdir -p "$CTL_ROOT/apps/fastgate"
      cd "$CTL_ROOT/apps/fastgate"
      cargo() {
        [[ $* == test && $FG_TEST_GO_CACHE == "$FG_TEST_RUNTIME"/go-cache.* &&
           -d $FG_TEST_GO_CACHE ]]
        printf '%s\\n' "$FG_TEST_GO_CACHE"
        return 41
      }
      for number in 1 2; do
        code=0
        path=$(fg_gate_rust_test fastgate) || code=$?
        [[ $code == 41 && ! -e $path ]]
        printf '%s\\n' "$path"
      done
    `, [checkout]);
    expect(result.code, result.stderr).toBe(0);
    const paths = result.stdout.trimEnd().split("\n");
    expect(paths).toHaveLength(2);
    expect(new Set(paths).size).toBe(2);
  } finally {
    await rm(checkout, { recursive: true, force: true });
  }
});

test.each([
  ["large grant on tmpfs", "17179869184", "tmpfs", "ram", "queued"],
  ["small grant on tmpfs", "8589934592", "tmpfs", "disk", "queued"],
  ["large grant on disk", "17179869184", "ext2/ext3", "disk", "queued"],
  ["native supervisor outside a grant", "17179869184", "tmpfs", "disk", ""],
])("Go fixture cache placement with a %s", async (_label, bytes, filesystem, parent, route) => {
  const checkout = await mkdtemp(join(tmpdir(), "fg-gate-go-placement-"));
  try {
    const result = await bash(`
      source scripts/gate/_queue.sh
      unset FG_GATE_ROUTE
      if [[ -n $5 ]]; then FG_GATE_ROUTE=$5; fi
      FASTGATE_LEASE_MEMORY=$2
      FG_TEST_RUNTIME="$1/disk"
      TMPDIR="$1/ram"
      mkdir -p "$TMPDIR"
      filesystem=$3
      stat() { printf '%s\\n' "$filesystem"; }
      path=$(fg_gate_go_fixture bash -c 'test -d "$FG_TEST_GO_CACHE" && printf "%s" "$FG_TEST_GO_CACHE"')
      [[ $path == "$1/$4"/go-cache.* && ! -e $path ]]
    `, [checkout, bytes, filesystem, parent, route]);
    expect(result.code, result.stderr).toBe(0);
  } finally {
    await rm(checkout, { recursive: true, force: true });
  }
});

test("Cargo worktree trim keeps warm units and refuses active or unproved roots", async () => {
  const checkout = await mkdtemp(join(tmpdir(), "fg-cargo-worktree-trim-"));
  try {
    const result = await bash('bash scripts/gate/tests/worktree-trim.sh "$1"', [checkout]);
    expect(result.code, result.stderr + result.stdout).toBe(0);
  } finally {
    await rm(checkout, { recursive: true, force: true });
  }
});
