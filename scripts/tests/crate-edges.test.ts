import { expect, test } from "bun:test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");

// Runs the check of the dependency edges on a workspace of the crates `base`, `lang` and `top`, where
// `uses` says what each one depends on and `allowed` is the text of the edges file.
async function edges(uses: Record<string, string[]>, allowed: string) {
  const logs = join(root, "logs");
  await mkdir(logs, { recursive: true });
  const fixture = await mkdtemp(join(logs, "fg-crate-edges-"));
  const crates = join(fixture, "fastgate/crates");
  try {
    for (const name of Object.keys(uses)) {
      const lib = join(crates, name, "src/lib.rs");
      await mkdir(dirname(lib), { recursive: true });
      await writeFile(lib, "pub fn one() {}\n");
    }
    await writeFile(join(crates, "dependencies.toml"), allowed);
    const packages = Object.entries(uses).map(([name, deps]) => ({
      name,
      manifest_path: join(crates, name, "Cargo.toml"),
      dependencies: deps.map((dep) => ({ name: dep, path: join(crates, dep), kind: null, target: null })),
    }));
    const result = Bun.spawnSync([
      "bash", "--norc", "-euo", "pipefail", "-c", `
        CTL_ROOT=$PWD rc=0
        fail() { printf '%s\\n' "$*" >&2; rc=1; }
        could_not_run() { printf '%s\\n' "$*" >&2; rc=3; }
        source "$1"
        check_crate_edges "$2"
        exit "$rc"
      `, "fixture", join(root, "scripts/config/_crate-checks.sh"), JSON.stringify({ packages }),
    ], { cwd: fixture });
    return { code: result.exitCode, err: result.stderr.toString().split("\n").filter(Boolean) };
  } finally {
    await rm(fixture, { recursive: true, force: true });
  }
}

const uses = { base: [], lang: ["base"], top: ["base", "lang"] };

test("a list of exactly the edges that the crates have passes", async () => {
  const exact = await edges(uses, 'base = []\nlang = ["base"]\ntop = ["*"]\n');
  expect(exact).toEqual({ code: 0, err: [] });
});

test("an edge that is not listed fails, and so does a listed one that no crate has", async () => {
  const missing = await edges(uses, 'base = []\nlang = []\ntop = ["*"]\n');
  expect(missing.code).toBe(1);
  expect(missing.err).toEqual([expect.stringContaining("lang depends on base (normal)")]);
  const unused = await edges({ ...uses, lang: [] }, 'base = []\nlang = ["base"]\ntop = ["*"]\n');
  expect(unused.code).toBe(1);
  expect(unused.err).toEqual([
    "fastgate/crates/dependencies.toml:2: lang lists base, but its Cargo.toml does not depend on it — remove it from the line",
  ]);
});
