import { afterAll, beforeAll, expect, test } from "bun:test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");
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

// The runner records the cores it had in metrics.json; NARROW compares against them, capped at the width.
test("a cold run is narrow by the cores it kept busy, not by one target's processes", async () => {
  const narrow = async (name: string, width: number, effective: number) => {
    const sample = join(fixture, name, "repo", "cold", "fastgate", "01");
    await mkdir(sample, { recursive: true });
    await writeFile(join(sample, "metrics.json"), JSON.stringify({ exit: 0, wall_s: 3, cores: 8 }));
    const report = { schema_version: 1, targets: [], width, effective_width: effective };
    await writeFile(join(sample, "stdout.log"), JSON.stringify(report, null, 2));
    const ran = Bun.spawn(["python3", "-I", join(root, "scripts/bench/check-sample.py"), sample], { stdout: "pipe" });
    return /flags .*NARROW/.test(await new Response(ran.stdout).text());
  };
  expect(await narrow("healthy", 1, 7)).toBe(false);
  expect(await narrow("one-core", 8, 1.2)).toBe(true);
});

test("bench scripts accept both rust.test.profile and legacy rust.test-profile", async () => {
  const py = `
import importlib.util, json, pathlib, sys, tempfile
sys.dont_write_bytecode = True
root = pathlib.Path(${JSON.stringify(root)})
sys.path.insert(0, str(root / "scripts/bench"))
def load(name, rel):
    spec = importlib.util.spec_from_file_location(name, root / rel)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod

preflight = load("preflight", "scripts/bench/preflight.py")
check_sample = load("check_sample", "scripts/bench/check-sample.py")
summarise = load("summarise", "scripts/bench/summarise.py")

old_toml = '[reserve]\\ncpu = "0"\\n[rust.test-profile]\\ndebug = 0\\nopt-level = 1\\n'
new_toml = '[reserve]\\ncpu = "0"\\n[rust.test.profile]\\ndebug = 0\\nopt-level = 1\\n'
assert preflight.split_profile(old_toml) == preflight.split_profile(new_toml)
assert preflight.profile_lines("rust.test-profile.debug = 0  home\\nrust.test-profile.opt-level = 1  home\\n") == ["debug = 0", "opt-level = 1"]
assert preflight.profile_lines("rust.test.profile.debug = 0  home\\nrust.test.profile.opt-level = 1  home\\n") == ["debug = 0", "opt-level = 1"]

with tempfile.TemporaryDirectory() as tmp:
    base = pathlib.Path(tmp)
    # debug_off judges only fastgate arms, and reads the home config when no target reports its profile.
    for tag, body in [("fastgate-old", old_toml), ("fastgate-new", new_toml)]:
        cfg = base / "configs" / tag
        cfg.mkdir(parents=True)
        (cfg / "home.fastgate.toml").write_text(body)
        sample = base / "repo" / "cold" / tag / "01"
        sample.mkdir(parents=True)
        assert check_sample.debug_off(sample, tag, []) is True
        measured = [{"settings": {"build": {"profile": {"debug": 2}}}}]
        assert check_sample.debug_off(sample, tag, measured) is False
        assert summarise.label(base, tag) == f"{tag}: debug = 0, opt-level = 1"
print("ok")
`;
  const ran = Bun.spawn(["python3", "-I", "-c", py], { stdout: "pipe", stderr: "pipe" });
  const exit = await ran.exited;
  const stderr = await new Response(ran.stderr).text();
  const stdout = await new Response(ran.stdout).text();
  expect({ exit, stdout: stdout.trim(), stderr }).toEqual({ exit: 0, stdout: "ok", stderr: "" });
});
