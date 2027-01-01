import { afterAll, beforeAll, expect, test } from "bun:test";
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");
const LOCKS = ["ctl-gate.lock", "fastgate-checkout.lock"];
let fixture = "", repo = "", bin = "", slot = "", slot_git = "";

// A git that, before each switch, tries what a starting run does: take a share of each of the slot's
// locks. It writes the answers to `switches`, and leaves a process behind that keeps every descriptor
// git was given, as a daemon that a git hook starts would.
const spying_git = (real: string, seen: string) => `#!/usr/bin/env bash
for word; do
  [[ $word == switch ]] || continue
  own=$("${real}" -C "$2" rev-parse --absolute-git-dir)
  for lock in ${LOCKS.join(" ")}; do
    if flock -n -s "$own/$lock" true; then echo "$lock open"; else echo "$lock held"; fi >> "${seen}"
  done
  sleep 20 >/dev/null 2>&1 & echo $! >> "${seen}.left"
  break
done
exec "${real}" "$@"
`;

function run(cmd: string[], cwd = repo) {
  const env = { PATH: `${bin}:${process.env.PATH}`, HOME: fixture,
    GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t",
    GIT_CONFIG_NOSYSTEM: "1" };
  const done = Bun.spawnSync(cmd, { cwd, env });
  return { code: done.exitCode, out: done.stdout.toString(), err: done.stderr.toString() };
}

function must(...cmd: string[]) {
  const done = run(cmd);
  expect(done.err + done.out + done.code).toEndWith("0");
  return done.out.trim();
}

const worktree = (...args: string[]) => run(["bash", "scripts/worktree/worktree.sh", ...args]);
const branch = () => must("git", "-C", slot, "branch", "--show-current");
const seen = async () => (await readFile(join(fixture, "switches"), "utf8")).trim().split("\n");

beforeAll(async () => {
  await mkdir(join(root, "logs"), { recursive: true });
  fixture = await mkdtemp(join(root, "logs", "fg-worktree-"));
  repo = join(fixture, "repo");
  bin = join(fixture, "bin");
  await mkdir(repo);
  await mkdir(bin);
  for (const part of ["scripts/common", "scripts/config", "scripts/gate", "scripts/worktree"]) {
    await cp(join(root, part), join(repo, part), { recursive: true });
  }
  await writeFile(join(repo, ".gitignore"), "/.worktrees/\n/.env\n/logs/\n");
  await writeFile(join(repo, ".env"), "BASE_DIR=.\nLOGS_DIR=${BASE_DIR}/logs\n");
  await writeFile(join(bin, "docker"), "#!/bin/sh\nexit 1\n", { mode: 0o755 });
  must("git", "init", "-q", "-b", "main");
  must("git", "add", "-A");
  must("git", "commit", "-q", "-m", "scripts");
  slot = must("bash", "scripts/worktree/worktree.sh", "create", "first").split("\n").at(-1)!;
  slot_git = must("git", "-C", slot, "rev-parse", "--absolute-git-dir");
  const real = Bun.which("git")!;
  await writeFile(join(bin, "git"), spying_git(real, join(fixture, "switches")), { mode: 0o755 });
}, 30_000);

afterAll(async () => {
  const left = await readFile(join(fixture, "switches.left"), "utf8").catch(() => "");
  for (const pid of left.split("\n").filter(Boolean)) {
    try { process.kill(Number(pid)); } catch { /* it has ended */ }
  }
  await rm(fixture, { recursive: true, force: true });
});

test("no run can start in a slot while ctl worktree switches it, and one can right after", async () => {
  const removed = worktree("remove", "first");
  expect(removed.err + removed.code).toBe("0");
  const created = worktree("create", "second");
  expect(created.code).toBe(0);
  expect(branch()).toBe("second");
  expect(await seen()).toEqual([...LOCKS, ...LOCKS].map((lock) => `${lock} held`));
  for (const lock of LOCKS) expect(run(["flock", "-n", "-s", join(slot_git, lock), "true"]).code).toBe(0);
}, 30_000);

test("a slot that a run shares is not switched", async () => {
  const on = branch();
  for (const lock of LOCKS) {
    const file = join(slot_git, lock);
    const holder = Bun.spawn(["flock", "--no-fork", "-s", file, "sh", "-c", "echo ready; exec sleep 20"], { stdout: "pipe" });
    await holder.stdout.getReader().read();
    const refused = worktree("remove", on);
    holder.kill();
    await holder.exited;
    expect(refused.err).toContain(`${file} is held`);
    expect(refused.code).toBe(1);
    expect(branch()).toBe(on);
  }
}, 30_000);

test("raw runs go side by side, and the slot is busy until the last one ends", async () => {
  const on = branch();
  const file = join(slot_git, "ctl-gate.lock");
  const hold = "cd \"$1\" && source scripts/common/_lib.sh && source scripts/gate/_lock.sh && gate_checkout_hold && echo ready && exec sleep 20";
  const start = async () => {
    const child = Bun.spawn(["bash", "-c", hold, "raw", slot], { stdout: "pipe", env: { PATH: process.env.PATH, HOME: fixture } });
    const first = await child.stdout.getReader().read();
    expect(new TextDecoder().decode(first.value)).toBe("ready\n");
    return child;
  };
  const [one, two] = [await start(), await start()];
  one.kill();
  await one.exited;
  const refused = worktree("remove", on);
  two.kill();
  await two.exited;
  expect(refused.err).toContain(`${file} is held`);
  expect(refused.code).toBe(1);
  expect(run(["flock", "-n", "-x", file, "true"]).code).toBe(0);
}, 30_000);
