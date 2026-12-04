import { expect, test } from "bun:test";
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fixtureEnv, fixtureGit as git } from "./fixture-env";

const root = resolve(import.meta.dir, "../../..");
const landingScript = "scripts/release/merge.sh";
const workspace = "apps/fastgate";
const appFile = `${workspace}/src/main.rs`;
const versionFile = `${workspace}/Cargo.toml`;
const lockFile = `${workspace}/Cargo.lock`;

async function put(dir: string, path: string, body: string, mode = 0o644) {
  const file = join(dir, path);
  await mkdir(dirname(file), { recursive: true });
  await writeFile(file, body, { mode });
}

const cargo = `#!/bin/bash
set -eu
case "$*" in
  --version) echo 'cargo fixture' ;;
  'update --workspace --offline --quiet')
    sed -i 's/0.1.10/0.1.11/' Cargo.lock
    if [[ $PWD == */apps/fastgate ]]; then
      if [[ \${ADD_UNEXPECTED:-0} == 1 ]]; then echo 'fn changed_during_raise() {}' >> src/main.rs; fi
    fi
    ;;
  'metadata --locked --offline --format-version 1')
    printf 'metadata %s\\n' "\${PWD##*/}" >> "$LANDING_TRACE"
    ;;
  *) exit 99 ;;
esac
`;

const ctl = `#!/bin/bash
set -eu
version=$(sed -n 's/^version = "\\(.*\\)"/\\1/p' apps/fastgate/Cargo.toml)
args=("$@")
if [[ \${args[1]} == --delta ]]; then args[2]=BASE; fi
trace=\${LANDING_TRACE:-$(dirname "$PWD")/trace}
printf '%s %s %s %s\\n' "$version" "\${CTL_MERGE:-unset}" "\${GATE_REUSE:-unset}" "\${args[*]}" >> "$trace"
if [[ \${args[1]} == --all && $version == 0.1.11 && \${FAIL_FINAL:-0} == 1 ]]; then exit 3; fi
if [[ -n \${GH_TOKEN:-} || -n \${ACTIONS_ID_TOKEN_REQUEST_TOKEN:-} ]]; then exit 42; fi
if [[ -e $(dirname "$PWD")/release-red ]]; then exit 3; fi
`;

function commit(dir: string, name: string) {
  git(dir, "add", "-A");
  git(dir, "commit", "--quiet", "-m", name);
}

async function initialiseFixture(dir: string, parityUsesCli = false) {
  for (const name of ["scripts/common", "scripts/config/_discovery.sh", "scripts/release", "scripts/worktree/_git.sh"]) {
    await mkdir(dirname(join(dir, name)), { recursive: true });
    await cp(join(root, name), join(dir, name), { recursive: true });
  }
  git(dir, "init", "--quiet", "--initial-branch=main", "--template=");
  git(dir, "config", "user.name", "Landing fixture");
  git(dir, "config", "user.email", "landing@example.test");
  git(dir, "config", "commit.gpgsign", "false");
  await put(dir, "ctl", ctl, 0o755);
  await put(dir, versionFile, '[workspace.package]\nversion = "0.1.10"\n');
  const appLock = 'version = 4\n\n[[package]]\nname = "fastgate"\nversion = "0.1.10"\n';
  await put(dir, lockFile, appLock);
  await put(dir, "tools/parity/Cargo.toml", "[package]\n");
  await put(dir, "tools/parity/Cargo.lock", parityUsesCli ? appLock : "version = 4\n");
  await put(dir, appFile, "fn main() {}\n");
  commit(dir, "Baseline");
}

async function land(options: {
  counter?: number;
  unexpected?: boolean;
  failFinal?: boolean;
  retry?: boolean;
  parityUsesCli?: boolean;
} = {}) {
  const logs = join(root, "logs");
  await mkdir(logs, { recursive: true });
  const fixture = await mkdtemp(join(logs, "fg-version-"));
  try {
    const main = join(fixture, "main");
    const slot = join(fixture, "slot");
    const trace = join(fixture, "trace");
    const tools = join(fixture, "bin");
    await writeFile(trace, "");
    await initialiseFixture(main, options.parityUsesCli);
    git(main, "worktree", "add", "--quiet", "-b", "feature", slot);
    await put(slot, appFile, 'fn main() { println!("feature"); }\n');
    commit(slot, "Feature");
    const base = Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: main }).stdout.toString().trim();
    if (options.counter !== undefined) {
      await put(main, ".git/ctl-landing-reuse", `${base} ${options.counter}\n`, 0o600);
    }
    await put(fixture, "bin/cargo", cargo, 0o755);
    const env = { ...fixtureEnv(), CTL_ROOT: main, GATE_REUSE: "1", PATH: `${tools}:${process.env.PATH}`,
      LANDING_TRACE: trace, ADD_UNEXPECTED: Number(!!options.unexpected).toString(),
      FAIL_FINAL: Number(!!options.failFinal).toString() };
    const result = Bun.spawnSync(["bash", landingScript, "feature"], { cwd: main, env });
    const retry = options.retry
      ? Bun.spawnSync(["bash", landingScript, "feature"], { cwd: main, env: { ...env, FAIL_FINAL: "0" } })
      : undefined;
    const next = Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: main }).stdout.toString().trim();
    return {
      code: result.exitCode,
      err: result.stderr.toString(),
      retry: retry?.exitCode,
      trace: (await readFile(trace, "utf8")).trim().split("\n"),
      landed: base !== next,
      version: await readFile(join(main, versionFile), "utf8"),
      parityLock: await readFile(join(main, "tools/parity/Cargo.lock"), "utf8"),
    };
  } finally {
    await rm(fixture, { recursive: true, force: true });
  }
}

test("landing gates the old workspace version and proves the committed bump offline", async () => {
  const result = await land({ counter: 4 });
  expect(result.code, result.err).toBe(0);
  expect(result.trace).toEqual([
    "0.1.10 1 1 gate --delta BASE",
    "metadata fastgate",
    "metadata parity",
  ]);
  expect(result.landed).toBe(true);
  expect(result.version).toContain('version = "0.1.11"');
});

test("the exact matching CLI row in parity's refreshed lockfile is covered by the proof", async () => {
  const result = await land({ counter: 4, parityUsesCli: true });
  expect(result.code, result.err).toBe(0);
  expect(result.trace).toEqual(["0.1.10 1 1 gate --delta BASE", "metadata fastgate", "metadata parity"]);
  expect(result.parityLock).toContain('version = "0.1.11"');
});

test("a non-version edit introduced by the raise must pass the full uncached gate", async () => {
  const result = await land({ counter: 4, unexpected: true, failFinal: true });
  expect(result.code).toBe(1);
  expect(result.trace.slice(0, 2)).toEqual([
    "0.1.10 1 1 gate --delta BASE",
    "0.1.11 1 0 gate --all --rerun",
  ]);
  expect(result.landed).toBe(false);
  expect(result.version).toContain('version = "0.1.10"');
});

test("retrying a refused version commit requires the full uncached gate on that commit", async () => {
  const result = await land({ counter: 4, unexpected: true, failFinal: true, retry: true });
  expect(result.code, result.err).toBe(1);
  expect(result.retry).toBe(0);
  expect(result.trace).toEqual([
    "0.1.10 1 1 gate --delta BASE",
    "0.1.11 1 0 gate --all --rerun",
    "0.1.11 1 0 gate --all --rerun",
    "metadata fastgate",
    "metadata parity",
  ]);
  expect(result.landed).toBe(true);
});

test.each([[undefined], [24]])("a counter of %s takes a full uncached landing", async counter => {
  const result = await land({ counter });
  expect(result.code, result.err).toBe(0);
  expect(result.trace[0]).toBe("0.1.10 1 0 gate --all --rerun");
  expect(result.landed).toBe(true);
});

async function release(red: boolean) {
  const logs = join(root, "logs");
  await mkdir(logs, { recursive: true });
  const fixture = await mkdtemp(join(logs, "fg-release-"));
  try {
    const checkout = join(fixture, "checkout");
    const trace = join(fixture, "trace");
    await initialiseFixture(checkout);
    if (red) await writeFile(join(fixture, "release-red"), "");
    // The registry lookup and publication both use local doubles. No network call is needed.
    await put(fixture, "bin/curl", '#!/bin/bash\n[[ $1 != --version ]] && printf 404 || echo fixture\n', 0o755);
    await put(fixture, "bin/gh", '#!/bin/bash\n[[ $1 != release ]] || echo published >> ../trace\n', 0o755);
    const sha = Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: checkout }).stdout.toString().trim();
    const env = { ...fixtureEnv(), CTL_ROOT: checkout, TMPDIR: fixture,
      PATH: `${join(fixture, "bin")}:${process.env.PATH}`, GITHUB_REPOSITORY: "fixture/fastgate",
      GH_TOKEN: "fixture", ACTIONS_ID_TOKEN_REQUEST_TOKEN: "fixture", RELEASE_SHA: sha };
    const result = Bun.spawnSync(["bash", "scripts/release/github-release.sh", "fastgate"], { cwd: checkout, env });
    return { code: result.exitCode, err: result.stderr.toString(), trace: await readFile(trace, "utf8") };
  } finally {
    await rm(fixture, { recursive: true, force: true });
  }
}

test("the fresh release gate withholds publishing credentials and blocks a refused release", async () => {
  const red = await release(true);
  expect(red.code, red.err).toBe(1);
  expect(red.trace).toBe("0.1.10 1 0 gate --all --rerun\n");
  const green = await release(false);
  expect(green.code, green.err).toBe(0);
  expect(green.trace).toBe("0.1.10 1 0 gate --all --rerun\npublished\n");
});
