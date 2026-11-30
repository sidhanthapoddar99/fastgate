import { expect, test } from "bun:test";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../../..");
const ctl = join(root, "ctl");
const key = process.env.FG_GATE_TEST_PIN;
const binary = process.env.FG_GATE_TEST_BINARY;
const live = key && binary ? test : test.skip;

function launch(argv: string[], cwd = root) {
  const job = Bun.spawn(argv, {
    cwd,
    env: {
      ...process.env,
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
    await writeFile(join(a, "fast-gate.toml"), `[share]\ncpu = "${cpu}"\nmemory = "${memory}MiB"\n`);
    await git(a, "add", "--", "fast-gate.toml");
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
        const snapshot = await launch([binary!, "queue", "--json"], a);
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
