import { expect, test } from "bun:test";
import { resolve } from "node:path";

const root = resolve(import.meta.dir, "../../..");

async function bash(body: string) {
  const child = Bun.spawn(["bash", "-eu", "-c", body], {
    cwd: root,
    stdout: "pipe",
    stderr: "pipe",
  });
  const [code, stderr] = await Promise.all([child.exited, new Response(child.stderr).text()]);
  expect(code, stderr).toBe(0);
}

test("released slots also need room in the Rust memory plan", async () => {
  await bash(`
    source scripts/gate/_lanes.sh
    source scripts/gate/_rust-width.sh
    TEST_JOB_MIB=2048
    scratch=$(mktemp -d)
    trap 'rm -r -- "$scratch"' EXIT
    fg_lane_empty() { [[ -f $1/cgroup.events && $(<"$1/cgroup.events") == 'populated 0' ]]; }
    mkdir "$scratch/check.slice" "$scratch/static.slice"
    printf 'populated 0\n' > "$scratch/check.slice/cgroup.events"
    printf 'populated 1\n' > "$scratch/static.slice/cgroup.events"
    FG_RUST_PLAN="$scratch/plan"
    {
      printf '2\\n8 6144 1536 2\\n'
      printf '2\\t512\\t%s\\t%s\\n' "$scratch/check" "$scratch/check.slice"
      printf '1\\t2560\\t%s\\t%s\\n' "$scratch/static" "$scratch/static.slice"
    } > "$FG_RUST_PLAN"

    fg_rust_budget_now
    [[ $FG_CTL_WORKER_THREADS == 2 && $FG_CTL_WORKER_MEMORY == 3072 ]]
    fg_lane_retired "$scratch/check"
    fg_rust_budget_now
    [[ $FG_CTL_WORKER_THREADS == 2 && $FG_CTL_WORKER_MEMORY == 3584 ]]
    printf 'incomplete\\n' > "$scratch/static"
    fg_rust_budget_now
    [[ $FG_CTL_WORKER_THREADS == 2 && $FG_CTL_WORKER_MEMORY == 3584 ]]
    fg_lane_retired "$scratch/static"
    fg_rust_budget_now
    [[ $FG_CTL_WORKER_THREADS == 2 && $FG_CTL_WORKER_MEMORY == 3584 ]]
    printf 'populated 0\n' > "$scratch/static.slice/cgroup.events"
    fg_rust_budget_now
    [[ $FG_CTL_WORKER_THREADS == 4 && $FG_CTL_WORKER_MEMORY == 6144 ]]
    sed -i '$d' "$FG_RUST_PLAN"
    ! fg_rust_budget_now
  `);
});

test("only the enrolled sibling scope can borrow the original gate grant", async () => {
  await bash(`
    source scripts/gate/_queue.sh
    parent=/user.slice/app-fixture.slice
    original="$parent/fixture.scope"
    lane="$parent/app-fixture-ladder12345678lint.slice/ctl-ladder-12345678lint.scope"
    fg_queue_verify_member "$original" "$original" "$parent"
    ! fg_queue_verify_member "$lane" "$original" "$parent"
    FG_CTL_LANE_SCOPE=$lane
    fg_queue_verify_member "$lane" "$original" "$parent"
    wrong="$parent/app-fixture-ladder12345678lint.slice/ctl-ladder-12345679lint.scope"
    FG_CTL_LANE_SCOPE=$wrong
    ! fg_queue_verify_member "$wrong" "$original" "$parent"
  `);
});

test("the parity reservation grows only when Rust can reuse its slots", async () => {
  await bash(`
    source scripts/gate/_schedule.sh
    FG_GATE_THREADS=13 FG_GATE_MEMORY=42496 TEST_JOB_MIB=2048
    fg_gate_suite_plan 1 1 0
    [[ $PARITY_LANE_THREADS == 2 && $RUST_LANE_THREADS == 10 ]]
    fg_gate_suite_plan 1 1 1
    [[ $PARITY_LANE_THREADS == 4 && $RUST_LANE_THREADS == 8 ]]
  `);
});
