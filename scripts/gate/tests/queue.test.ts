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
        printf '%s\\n%s\\n%s\\n' "$CTL_ROOT" "$CTL_ROOT/cargo" "$5" > "$FG_CTL_QUEUE_SESSION/request"
        if [[ $6 == 0 ]]; then jq() { return 1; }; fi
        cd "$CTL_ROOT"
        fg_gate_rust_test fast-gate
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
          join(checkout, "cargo"), "__ctl-test-cache", "fast-gate", "--",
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
