import { expect, test } from "bun:test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../../..");
const skillPointer = "references/" + "01a_example-page.md";
const issuePointer = "data/" + "todo/2026-example";
const trackerPointer = "data/" + "tasks/2026-example";

async function scan(files: Record<string, string>, exceptions = "", mockedTools: Record<string, string> = {}) {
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
        check_source_sizes
        failed=0
        check_doc_pointers matches
        exit "$rc"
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

test("batched source checks keep warning scope, exceptions, and filename and line evidence", async () => {
  const long = "source\n".repeat(501);
  const result = await scan({
    "apps/one:two.rs": long,
    "apps/check this\nfile.sh": long,
    "apps/limit.rs": "source\n".repeat(500) + "no final newline",
    "apps/except.rs": long + skillPointer,
    "apps/generated/third.rs": long,
    "apps/fourth.gen.ts": long,
    "apps/types.d.ts": long,
    "apps/script.min.js": long,
    "apps/query.sql": long,
    "apps/README.md": skillPointer,
    "apps/binary": "\0" + skillPointer,
    "apps/target/ignored.rs": long + skillPointer,
    "docker/source.sh": long + trackerPointer,
    "scripts/with: spaces.conf": `clean\n${skillPointer} ${issuePointer}\n${trackerPointer}\n`,
  }, "- size-cap apps/except.rs because it is a fixture\n- doc-pointer apps/except.rs");
  expect(result.code).toBe(1);
  expect(result.out).toContain("apps/one:two.rs has 501 lines");
  expect(result.out).toContain("apps/check this\nfile.sh has 501 lines");
  expect(result.out).toContain("2 file(s) over 500 lines");
  expect(result.err.split("\n").filter(Boolean)).toEqual([
    expect.stringContaining("docker/source.sh:502 names"),
    expect.stringContaining("scripts/with: spaces.conf:2 names"),
    expect.stringContaining("scripts/with: spaces.conf:3 names"),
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
      [[ $* == 'ls-files -z -co --exclude-standard -- ctl apps scripts docker' ]] || exit 99
      printf 'apps/source.rs\\0'
      exit 2
    `,
  });
  expect(result.code).toBe(2);
  expect(result.out).toBe("");
});
