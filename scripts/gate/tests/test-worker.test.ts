// The worker of `ctl test`: it starts the installed fastgate, hands its exit code on, and never
// reads a run that could not happen as a pass. A stand-in on PATH prints the arguments it got.
import { afterAll, beforeAll, expect, test } from "bun:test";
import { mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../../..");
let fixture: string;
beforeAll(async () => { fixture = await mkdtemp(join(tmpdir(), "test-worker-")); });
afterAll(async () => { await rm(fixture, { recursive: true, force: true }); });

const FAKE = `#!/usr/bin/env bash
printf 'fastgate-args:'; printf ' [%s]' "$@"; printf '\\n'
exit "$FAKE_EXIT"
`;

// A PATH of our own, so a fastgate installed on this machine can never answer.
async function run(args: string[], exit: number | null) {
  const bin = await mkdtemp(join(fixture, "bin-"));
  for (const tool of ["bash", "env", "git", "dirname", "basename", "grep", "sed", "cat", "awk", "tr", "sort", "head", "date", "mktemp", "rm", "id", "uname"]) {
    const found = Bun.which(tool);
    if (found) await symlink(found, join(bin, tool));
  }
  if (exit !== null) await writeFile(join(bin, "fastgate"), FAKE, { mode: 0o755 });
  const done = Bun.spawnSync([join(bin, "bash"), "scripts/test/test.sh", ...args], { cwd: root,
    env: { PATH: bin, HOME: fixture, FAKE_EXIT: String(exit ?? 0) } });
  return { code: done.exitCode, out: done.stdout.toString() + done.stderr.toString() };
}

test("a run starts the installed fastgate and keeps going after a failure", async () => {
  const done = await run([], 0);
  expect(done.out).toContain("fastgate-args: [run] [--no-fail-fast]\n");
  expect(done.out).toContain("tests passed");
  expect(done.code).toBe(0);
});

test("a name filter reaches fastgate whole, also one that looks like a flag", async () => {
  expect((await run(["fastgate", "--", "a b::$c"], 0)).out).toContain("[run] [--no-fail-fast] [--filter=a b::$c]");
  expect((await run(["fastgate", "--", "--skip"], 0)).out).toContain("[--filter=--skip]");
});

test("a failed run is red, and one that could not judge exits 3", async () => {
  for (const exit of [1, 2, 70, 130]) {
    const red = await run([], exit);
    expect(red.out).toContain("tests failed");
    expect(red.code).toBe(1);
  }
  const unknown = await run([], 3);
  expect(unknown.out).toContain("nothing was proved there");
  expect(unknown.out).not.toContain("tests passed");
  expect(unknown.code).toBe(3);
});

test("with no fastgate the run exits 3 and names the install line", async () => {
  const done = await run([], null);
  expect(done.out).toContain("fastgate is not installed");
  expect(done.out).toContain("/main/install.sh | sh");
  expect(done.code).toBe(3);
});
