import { expect, test } from "bun:test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");
const skillPointer = "references/" + "01a_example-page.md";
const optimizationPointer = "optimizations/" + "01_example-page.md";
const issuePointer = "data/" + "todo/2026-example";
const trackerPointer = "data/" + "tasks/2026-example";

// Run the source checks in a fixture that holds these files: `steps` are the shell lines that run the
// checks and exit, and an exception is recorded when `exceptions` holds its text.
async function fixtureRun(files: Record<string, string>, exceptions: string, steps: string, mockedTools: Record<string, string>) {
  const logs = join(root, "logs");
  await mkdir(logs, { recursive: true });
  const fixture = await mkdtemp(join(logs, "fg-source-check-"));
  const bin = join(fixture, "bin");
  try {
    for (const [name, contents] of Object.entries(files)) {
      const path = join(fixture, name);
      await mkdir(dirname(path), { recursive: true });
      await writeFile(path, contents);
    }
    await mkdir(bin);
    for (const [tool, body] of Object.entries(mockedTools)) {
      await writeFile(join(bin, tool), "#!/bin/bash\n" + body + "\n", { mode: 0o700 });
    }
    const result = Bun.spawnSync([
      "bash", "-euo", "pipefail", "-c", `
        source "$1"
        exception_notes=$2
        exception_recorded() { [[ $exception_notes == *"$1"* ]]; }
        rc=0; failed=0
        fail() { printf '%s\\n' "$*" >&2; failed=1; rc=1; }
        could_not_run() { printf '%s\\n' "$*" >&2; failed=1; if (( rc == 0 )); then rc=3; fi; }
        pass() { if (( ! failed )); then printf '%s\\n' "$*"; fi; }
        warn() { printf '%s\\n' "$*"; }
        say() { printf '%s\\n' "$*"; }
        source_check_files > files
        source_check_candidates files
        ${steps}
      `, "fixture", join(root, "scripts/config/_source-checks.sh"), exceptions,
    ], {
      cwd: fixture,
      env: { PATH: `${bin}:${process.env.PATH}`, HOME: fixture, GIT_CEILING_DIRECTORIES: logs },
    });
    return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
  } finally {
    await rm(fixture, { recursive: true, force: true });
  }
}

const scan = (files: Record<string, string>, exceptions = "", mockedTools: Record<string, string> = {}) =>
  fixtureRun(files, exceptions, 'check_source_sizes; failed=0; check_doc_pointers matches; exit "$rc"', mockedTools);

test("batched source checks keep warning scope, exceptions, and filename and line evidence", async () => {
  const long = "source\n".repeat(501);
  const result = await scan({
    "apps/one:two.rs": long,
    "apps/check this\nfile.sh": long,
    "apps/limit.rs": "source\n".repeat(500) + "no final newline",
    "apps/except.rs": long + skillPointer + "\n" + optimizationPointer,
    "apps/generated/third.rs": long,
    "apps/fourth.gen.ts": long,
    "apps/types.d.ts": long,
    "apps/script.min.js": long,
    "apps/query.sql": long,
    "apps/README.md": skillPointer + "\n" + optimizationPointer,
    "apps/binary": "\0" + skillPointer + "\n" + optimizationPointer,
    "apps/target/ignored.rs": long + skillPointer + "\n" + optimizationPointer,
    "docker/source.sh": long + trackerPointer,
    "scripts/with: spaces.conf": `clean\n${skillPointer} ${issuePointer}\n${trackerPointer}\n${optimizationPointer}\n`,
  }, "- size-cap apps/except.rs because it is a fixture\n- doc-pointer apps/except.rs");
  expect(result.code).toBe(1);
  expect(result.out).toContain("apps/one:two.rs has 501 lines");
  expect(result.out).toContain("apps/check this\nfile.sh has 501 lines");
  expect(result.out).toContain("2 file(s) over 500 lines");
  expect(result.err.split("\n").filter(Boolean)).toEqual([
    expect.stringContaining("docker/source.sh:502 names"),
    expect.stringContaining("scripts/with: spaces.conf:2 names"),
    expect.stringContaining("scripts/with: spaces.conf:3 names"),
    expect.stringContaining("scripts/with: spaces.conf:4 names"),
  ]);
});

test("no doc match keeps long-source warnings advisory", async () => {
  const result = await scan({ "apps/source.rs": "source\n".repeat(501) });
  expect(result.code).toBe(0);
  expect(result.err).toBe("");
  expect(result.out).toContain("1 file(s) over 500 lines");
  expect(result.out).toContain("no code, script or compose file names a doc page or tracker issue");
});

test("failed batched readers cannot produce an OK size or doc-pointer result", async () => {
  const result = await scan({ "apps/source.rs": "source\n" }, "size-cap apps/source.rs", {
    wc: "exit 2",
    grep: "exit 2",
  });
  expect(result.code).toBe(3);
  expect(result.err).toContain("could not count source lines");
  expect(result.err).toContain("could not scan source for doc pointers");
  expect(result.out).toBe("");
});

test("an incomplete Git listing fails even after it emits candidate paths", async () => {
  const result = await scan({ "apps/source.rs": "source\n" }, "", {
    git: `
      if [[ $1 == rev-parse ]]; then echo true; exit; fi
      [[ $* == 'ls-files -z -co --exclude-standard -- ctl apps fastgate scripts docker' ]] || exit 99
      printf 'apps/source.rs\\0'
      exit 2
    `,
  });
  expect(result.code).toBe(2);
  expect(result.out).toBe("");
});

const queue = "fastgate/crates/engine/queue/src";
const fork = '#[cfg(target_os = "linux")]\n';

const forks = (files: Record<string, string>, allowance = "", mockedTools: Record<string, string> = {}) =>
  fixtureRun({ ...files, "allowance.txt": allowance }, "", 'check_platform_forks matches allowance.txt; exit "$rc"', mockedTools);

test("a target_os fork in scoped code fails with its line, and only there", async () => {
  const result = await forks({
    [`${queue}/launch.rs`]: "fn a() {}\n" + fork,
    [`${queue}/store/mod.rs`]: '// target_os = "linux" in a comment\n#[cfg(all(test, target_os = "linux"))]\nmod tests;\n',
    [`${queue}/machine/units.rs`]: fork,
    [`${queue}/disk.rs`]: fork,
    "fastgate/crates/engine/run/src/session/mod.rs": fork,
    "fastgate/crates/interface/cli/src/frame/mod.rs": fork,
    "fastgate/crates/interface/cli/src/commands/run.rs": '#[cfg(all(test, target_os = "macos"))]\n',
    "fastgate/crates/interface/cli/src/runview/model.rs": fork,
    [`${queue}/lease.rs`]: '#[cfg(all(test, target_os = "linux"))]\npub(crate) mod tests;\n',
    "fastgate/crates/engine/exec/src/isolation.rs": fork,
  });
  expect(result.code).toBe(1);
  expect(result.err.split("\n").filter(Boolean).sort()).toEqual([
    expect.stringContaining(`${queue}/launch.rs:2 forks on the platform`),
    expect.stringContaining("run/src/session/mod.rs:1 forks on the platform"),
    expect.stringContaining("cli/src/commands/run.rs:1 forks on the platform"),
    expect.stringContaining("cli/src/frame/mod.rs:1 forks on the platform"),
    expect.stringContaining("cli/src/runview/model.rs:1 forks on the platform"),
  ]);
});

test("a recorded allowance holds a file to exactly its count", async () => {
  const run = "fastgate/crates/engine/run/src/lib.rs";
  const exact = await forks({ [run]: fork + fork }, `# forks left\n2 ${run}\n`);
  expect(exact.code).toBe(0);
  expect(exact.out).toContain("beyond its recorded allowance");
  const over = await forks({ [run]: fork + fork + fork }, `2 ${run}\n`);
  expect(over.code).toBe(1);
  expect(over.err).toContain("3 times, over its allowance of 2");
  const under = await forks({ [run]: fork }, `2 ${run}\n`);
  expect(under.code).toBe(1);
  expect(under.err).toContain("1 times, under its allowance of 2");
  const gone = await forks({ "apps/other.rs": "" }, `2 ${run}\n`);
  expect(gone.code).toBe(1);
  expect(gone.err).toContain("0 times, under its allowance of 2");
});

test("a fork scan that cannot run, or an allowance it cannot read, never passes", async () => {
  const failed = await forks({ [`${queue}/lib.rs`]: fork }, "", { grep: "exit 2" });
  expect(failed.code).toBe(3);
  expect(failed.err).toContain("could not scan source for platform forks");
  expect(failed.out).toBe("");
  const unreadable = await forks({ [`${queue}/lib.rs`]: "" }, "two apps/x.rs\n");
  expect(unreadable.code).toBe(3);
  expect(unreadable.err).toContain("could not interpret the platform fork allowance line");
});

test("every spelling of a platform fork counts, and the Linux and Unix test forms gate only a module", async () => {
  const run = "fastgate/crates/engine/run/src";
  const result = await forks({
    [`${run}/a.rs`]: "#[cfg(unix)]\nuse x;\n",
    [`${run}/b.rs`]: "#[cfg(not(windows))]\nfn b() {}\n",
    [`${run}/c.rs`]: "let d = if cfg!(windows) { 1 } else { 2 };\n",
    [`${run}/d.rs`]: '#[cfg(target_family = "wasm")]\nfn d() {}\n',
    [`${run}/e.rs`]: '#[cfg_attr(windows, path = "e/windows.rs")]\nmod e;\n',
    [`${run}/f.rs`]: "#[cfg(all(test, unix))]\nmod tests;\n",
    [`${run}/g.rs`]: '#[cfg(all(test, target_os = "linux"))]\nfn helper() {}\n',
    [`${run}/h.rs`]: '#[cfg(all(test, target_os = "linux"))]\nmod tests {\n}\n',
    [`${run}/i.rs`]: "fn windows_path() {}\nlet unix = 1;\n",
    [`${run}/j.rs`]: "#[cfg(all(test, unix))]\nfn helper() {}\n",
    [`${run}/k.rs`]: "#[cfg(all(test, windows))]\nmod tests;\n",
    [`${run}/l.rs`]: "#[cfg(all(unix, test))]\nmod tests;\n",
    [`${run}/m.rs`]: "    #[cfg(all(test, unix))]\n    pub(crate) mod unix_tests;\n",
  });
  expect(result.code).toBe(1);
  const lines = result.err.split("\n").filter(Boolean);
  for (const name of ["a", "b", "c", "d", "e", "k", "l"]) {
    expect(lines).toContainEqual(expect.stringContaining(`${run}/${name}.rs:1 forks on the platform`));
  }
  for (const name of ["g", "j"]) {
    expect(lines).toContainEqual(expect.stringContaining(`${run}/${name}.rs:1 gates something other than a test module`));
  }
  const accepted = ["/f.rs", "/h.rs", "/i.rs", "/m.rs"];
  expect(lines.filter((line) => accepted.some((name) => line.includes(name)))).toEqual([]);
  expect(lines).toHaveLength(9);
});

test("Rust that starts git by name fails with its line, except the fixture helper", async () => {
  const result = await fixtureRun({
    "fastgate/crates/a/src/tests.rs": 'fn a() {\n    let c = Command::new("git");\n}\n',
    "fastgate/crates/b/src/lib.rs": 'let c = std::process::Command::new(if cfg!(windows) { "git" } else { "/usr/bin/git" });\n',
    "fastgate/crates/c/src/run.rs": 'let c = Command::new(fastgate_base::executable::program("git"));\n',
    "fastgate/crates/shared/base/src/test_git.rs": 'let c = Command::new("git");\n',
  }, "", 'check_git_launches matches; exit "$rc"', {});
  expect(result.code).toBe(1);
  expect(result.err.split("\n").filter(Boolean).sort()).toEqual([
    expect.stringContaining("fastgate/crates/a/src/tests.rs:2 starts git by name"),
    expect.stringContaining("fastgate/crates/b/src/lib.rs:1 starts git by name"),
  ]);
});

test("clearing the environment after the fixture helper fails with its line", async () => {
  const result = await fixtureRun({
    "fastgate/crates/a/src/tests.rs":
      "fn a() {\n    let c = fastgate_base::test_git::command(root)\n        .args([\"init\"])\n        .env_clear()\n        .status();\n    other.env_clear();\n}\n",
    "fastgate/crates/b/src/tests.rs": "let c = fastgate_base::test_git::command(root).env_clear();\n",
  }, "", 'check_git_launches matches; exit "$rc"', {});
  expect(result.code).toBe(1);
  expect(result.err.split("\n").filter(Boolean).sort()).toEqual([
    expect.stringContaining("fastgate/crates/a/src/tests.rs:4 clears the fixture git's environment"),
    expect.stringContaining("fastgate/crates/b/src/tests.rs:1 clears the fixture git's environment"),
  ]);
});

const names = (files: Record<string, string>, mockedTools: Record<string, string> = {}) =>
  fixtureRun(files, "", 'check_tool_names matches; exit "$rc"', mockedTools);

test("product code, schemas and skill that name ctl or the template's scripts fail with the line, and tests may", async () => {
  const command = "ct" + "l";
  const result = await names({
    "fastgate/crates/a/src/lib.rs": `// clean\n// run ./${command} check first\n`,
    "fastgate/crates/a/src/macos.rs": `sys${command} system${command} launch${command} ${command}_x x-${command} versions.rs\n`,
    "fastgate/crates/a/src/tests.rs": `${command} check\n`,
    "fastgate/crates/a/tests/main.rs": `${command} check\n`,
    "fastgate/crates/a/README.md": "landing.sh, versions.sh and migrate-test.sh\n",
    "fastgate/schemas/fastgate.schema.json": '"scripts/common/memory-scope.sh"\n',
    "plugins/fastgate/skills/fastgate/SKILL.md": "Load the project-" + "setup skill.\n",
    "plugins/fastgate/skills/fastgate/templates/starter/repo.toml": `command = ["./${command}", "check"]\n`,
    "plugins/fastgate/skills/fastgate/templates/web/app.test.ts": `${command}\n`,
    "scripts/config/check.sh": `# ${command} check\n`,
  });
  expect(result.code).toBe(1);
  expect(result.out).toBe("");
  expect(result.err.split("\n").filter(Boolean).sort()).toEqual([
    expect.stringMatching(/^fastgate\/crates\/a\/README\.md:1 names 'landing\.sh'/),
    expect.stringMatching(/^fastgate\/crates\/a\/README\.md:1 names 'migrate-test\.sh'/),
    expect.stringMatching(/^fastgate\/crates\/a\/README\.md:1 names 'versions\.sh'/),
    expect.stringMatching(/^fastgate\/crates\/a\/src\/lib\.rs:2 names '\/ctl'/),
    expect.stringMatching(/^fastgate\/schemas\/fastgate\.schema\.json:1 names 'scripts\/common\/'/),
    expect.stringMatching(/^plugins\/fastgate\/skills\/fastgate\/SKILL\.md:1 names 'project-setup'/),
    expect.stringMatching(/^plugins\/fastgate\/skills\/fastgate\/templates\/starter\/repo\.toml:1 names '\/ctl'/),
  ]);
});

test("words that only contain ctl pass, and a scan that cannot run never does", async () => {
  const clean = await names({ "fastgate/crates/a/src/lib.rs": "sysctl::Ctl::new(name)\n" });
  expect(clean.code).toBe(0);
  expect(clean.out).toContain("no product code, schema or skill file names ctl");
  const broken = await names({ "fastgate/crates/a/src/lib.rs": "clean\n" }, { grep: "exit 2" });
  expect(broken.code).toBe(3);
  expect(broken.out).toBe("");
  expect(broken.err).toContain("could not scan the product's files for ctl names");
});
