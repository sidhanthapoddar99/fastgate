import { afterAll, beforeAll, expect, test } from "bun:test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../../..");
const REPLAY = "fastgate: reused this run's Cargo build of the target's group\n";
const build = (seconds: number) =>
  `   Compiling quote v1.0.0\n   Compiling syn v2.0.0\n    Finished \`test\` profile [unoptimized] target(s) in ${seconds}s\n`;
let fixture = "";

beforeAll(async () => {
  await mkdir(join(root, "logs"), { recursive: true });
  fixture = await mkdtemp(join(root, "logs", "bench-test-"));
});
afterAll(() => rm(fixture, { recursive: true, force: true }));

// The counts check-sample.py prints for one cold sample whose targets have these logs.
async function compiled(name: string, logs: string[]) {
  const sample = join(fixture, name, "repo", "cold", "fastgate", "01");
  await mkdir(join(sample, "fastgate-run", "1"), { recursive: true });
  await writeFile(join(sample, "metrics.json"), JSON.stringify({ exit: 0, wall_s: 3 }));
  for (const [at, log] of logs.entries()) await writeFile(join(sample, "fastgate-run", "1", `target-${at}.log`), log);
  const ran = Bun.spawn(["python3", "-I", join(root, "scripts/bench/check-sample.py"), sample], { stdout: "pipe" });
  return (await new Response(ran.stdout).text()).match(/Compiling lines (\d+), distinct (\d+), repeats (\d+)/)?.slice(1).map(Number);
}

test("a build that targets share counts once", async () => {
  expect(await compiled("shared", [build(3), REPLAY + build(3), REPLAY + build(3)])).toEqual([2, 2, 0]);
});

test("two builds of the same crates count twice", async () => {
  expect(await compiled("split", [build(3), build(4)])).toEqual([4, 2, 2]);
  expect(await compiled("split-equal", [build(3), build(3)])).toEqual([4, 2, 2]);
});

test("a shared build counts when no log holds the build itself", async () => {
  expect(await compiled("orphan", [build(3), REPLAY + build(9)])).toEqual([4, 2, 2]);
});
