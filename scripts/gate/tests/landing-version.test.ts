import { expect, test } from "bun:test";
import { cp, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fixtureEnv, fixtureGit as git } from "./fixture-env";

const root = resolve(import.meta.dir, "../../..");
const landingScript = "scripts/release/merge.sh";
const workspace = "apps/fastgate";
const appFile = `${workspace}/src/main.rs`;
const versionFile = `${workspace}/VERSION`;
const lockFile = `${workspace}/Cargo.lock`;
const versionStep = "scripts/release/versions.sh";
const landingTimeout = 30_000;

async function put(dir: string, path: string, body: string, mode = 0o644) {
  const file = join(dir, path);
  await mkdir(dirname(file), { recursive: true });
  await writeFile(file, body, { mode });
}

const cargo = `#!/bin/bash
echo 'the version transaction called cargo directly' >&2
exit 99
`;

const ctl = `#!/bin/bash
set -eu
version=$(<apps/fastgate/VERSION)
args=("$@")
if [[ \${args[1]} == --delta ]]; then args[2]=BASE; fi
trace=\${LANDING_TRACE:-$(dirname "$PWD")/trace}
printf '%s %s %s %s\\n' "$version" "\${CTL_MERGE:-unset}" "\${GATE_REUSE:-unset}" "\${args[*]}" >> "$trace"
if [[ \${args[1]} == --all && $version == 0.1.11 && \${FAIL_FINAL:-0} == 1 ]]; then exit 3; fi
if [[ -n \${GH_TOKEN:-} || -n \${ACTIONS_ID_TOKEN_REQUEST_TOKEN:-} ]]; then exit 42; fi
if [[ -e $(dirname "$PWD")/release-red ]]; then exit 3; fi
`;

const versions = `#!/bin/bash
set -eu
before=$(<apps/fastgate/VERSION)
bash scripts/release/fixture-versions.sh "$@"
if [[ \${ADD_UNEXPECTED:-0} == 1 && $before != "$(<apps/fastgate/VERSION)" ]]; then
  printf 'fn changed_during_raise() {}\\n' >> apps/fastgate/src/main.rs
fi
`;

function commit(dir: string, name: string) {
  git(dir, "add", "-A");
  git(dir, "commit", "--quiet", "-m", name);
}

async function initialiseFixture(dir: string) {
  for (const name of ["scripts/common", "scripts/config/_discovery.sh", "scripts/gate", "scripts/release", "scripts/worktree/_git.sh"]) {
    await mkdir(dirname(join(dir, name)), { recursive: true });
    await cp(join(root, name), join(dir, name), { recursive: true });
  }
  git(dir, "init", "--quiet", "--initial-branch=main", "--template=");
  git(dir, "config", "user.name", "Landing fixture");
  git(dir, "config", "user.email", "landing@example.test");
  git(dir, "config", "commit.gpgsign", "false");
  await put(dir, "ctl", ctl, 0o755);
  await cp(join(dir, versionStep), join(dir, "scripts/release/fixture-versions.sh"));
  await put(dir, versionStep, versions, 0o755);
  await put(dir, versionFile, "0.1.10\n");
  await put(dir, `${workspace}/Cargo.toml`, '[package]\nname = "fastgate"\nversion = "0.0.0"\n');
  const appLock = 'version = 4\n\n[[package]]\nname = "fastgate"\nversion = "0.0.0"\n';
  await put(dir, lockFile, appLock);
  await put(dir, "tools/parity/Cargo.toml", "[package]\n");
  await put(dir, "tools/parity/Cargo.lock", appLock);
  await put(dir, appFile, "fn main() {}\n");
  commit(dir, "Baseline");
}

async function land(options: {
  counter?: number;
  unexpected?: boolean;
  failFinal?: boolean;
  retry?: boolean;
  consecutive?: boolean;
  migrated?: boolean;
  versionLink?: boolean;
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
    await initialiseFixture(main);
    if (options.migrated) {
      await rm(join(main, versionFile));
      await put(main, `${workspace}/Cargo.toml`, '[package]\nname = "fastgate"\nversion = "0.1.14"\n');
      commit(main, "Legacy main with a newer release version");
    }
    git(main, "worktree", "add", "--quiet", "-b", "feature", slot);
    if (options.migrated) {
      await put(slot, versionFile, "0.1.10\n");
      await put(slot, `${workspace}/Cargo.toml`, '[package]\nname = "fastgate"\nversion = "0.0.0"\n');
    }
    const outsideVersion = join(fixture, "outside-version");
    if (options.versionLink) {
      await writeFile(outsideVersion, "0.1.10\n");
      await rm(join(slot, versionFile));
      await symlink(outsideVersion, join(slot, versionFile));
    }
    await put(slot, appFile, 'fn main() { println!("feature"); }\n');
    commit(slot, "Feature");
    const base = Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: main }).stdout.toString().trim();
    if (options.counter !== undefined) {
      await put(main, ".git/ctl-landing-reuse", `${base} ${options.counter}\n`, 0o600);
    }
    await put(fixture, "bin/cargo", cargo, 0o755);
    await put(fixture, "bin/getent", `#!/bin/bash
printf 'fixture:x:%s:%s::%s:/bin/bash\\n' "$EUID" "$(id -g)" "$LANDING_FIXTURE_HOME"
`, 0o755);
    const env = { ...fixtureEnv(), CTL_ROOT: main, GATE_REUSE: "1", PATH: `${tools}:${process.env.PATH}`,
      LANDING_FIXTURE_HOME: fixture, LANDING_TRACE: trace, ADD_UNEXPECTED: Number(!!options.unexpected).toString(),
      FAIL_FINAL: Number(!!options.failFinal).toString() };
    const result = Bun.spawnSync(["bash", landingScript, "feature"], { cwd: main, env });
    const retry = options.retry
      ? Bun.spawnSync(["bash", landingScript, "feature"], { cwd: main, env: { ...env, FAIL_FINAL: "0" } })
      : undefined;
    let consecutive = undefined;
    if (options.consecutive && result.exitCode === 0) {
      git(slot, "switch", "--quiet", "-c", "second");
      await put(slot, appFile, 'fn main() { println!("second feature"); }\n');
      commit(slot, "Second feature");
      consecutive = Bun.spawnSync(["bash", landingScript, "second"], { cwd: main, env });
    }
    const next = Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: main }).stdout.toString().trim();
    return {
      code: result.exitCode,
      err: result.stderr.toString(),
      retry: retry?.exitCode,
      consecutive: consecutive?.exitCode,
      consecutiveErr: consecutive?.stderr.toString(),
      trace: (await readFile(trace, "utf8")).trim().split("\n"),
      landed: base !== next,
      version: await readFile(join(main, versionFile), "utf8"),
      outsideVersion: options.versionLink ? await readFile(outsideVersion, "utf8") : undefined,
      appLock: await readFile(join(main, lockFile), "utf8"),
      parityLock: await readFile(join(main, "tools/parity/Cargo.lock"), "utf8"),
    };
  } finally {
    await rm(fixture, { recursive: true, force: true });
  }
}

test("landing gates the old product version and proves the committed bump without calling Cargo", async () => {
  const result = await land({ counter: 4 });
  expect(result.code, result.err).toBe(0);
  expect(result.trace).toEqual([
    "0.1.10 1 1 gate --delta BASE",
  ]);
  expect(result.landed).toBe(true);
  expect(result.version).toBe("0.1.11\n");
}, landingTimeout);

test("two consecutive landings raise the product version without changing either Cargo lock", async () => {
  const result = await land({ counter: 4, consecutive: true });
  expect(result.code, result.err).toBe(0);
  expect(result.consecutive, result.consecutiveErr).toBe(0);
  expect(result.trace).toEqual([
    "0.1.10 1 1 gate --delta BASE",
    "0.1.11 1 1 gate --delta BASE",
  ]);
  expect(result.version).toBe("0.1.12\n");
  const unchanged = 'version = 4\n\n[[package]]\nname = "fastgate"\nversion = "0.0.0"\n';
  expect(result.appLock).toBe(unchanged);
  expect(result.parityLock).toBe(unchanged);
}, landingTimeout);

test("the first VERSION landing advances the newer legacy version on main", async () => {
  const result = await land({ counter: 4, migrated: true });
  expect(result.code, result.err).toBe(0);
  expect(result.trace[0]).toBe("0.1.10 1 1 gate --delta BASE");
  expect(result.version).toBe("0.1.15\n");
}, landingTimeout);

test("the version transaction refuses a linked product file before writing", async () => {
  const result = await land({ counter: 4, versionLink: true });
  expect(result.code).toBe(1);
  expect(result.err).toContain("must be a regular, non-executable version file");
  expect(result.landed).toBe(false);
  expect(result.outsideVersion).toBe("0.1.10\n");
}, landingTimeout);

test("a non-version edit introduced by the raise must pass the full uncached gate", async () => {
  const result = await land({ counter: 4, unexpected: true, failFinal: true });
  expect(result.code).toBe(1);
  expect(result.trace.slice(0, 2)).toEqual([
    "0.1.10 1 1 gate --delta BASE",
    "0.1.11 1 0 gate --all --rerun",
  ]);
  expect(result.landed).toBe(false);
  expect(result.version).toBe("0.1.10\n");
}, landingTimeout);

test("retrying a refused version commit requires the full uncached gate on that commit", async () => {
  const result = await land({ counter: 4, unexpected: true, failFinal: true, retry: true });
  expect(result.code, result.err).toBe(1);
  expect(result.retry).toBe(0);
  expect(result.trace).toEqual([
    "0.1.10 1 1 gate --delta BASE",
    "0.1.11 1 0 gate --all --rerun",
    "0.1.11 1 0 gate --all --rerun",
  ]);
  expect(result.landed).toBe(true);
}, landingTimeout);

test.each([[undefined], [24]])("a counter of %s takes a full uncached landing", async counter => {
  const result = await land({ counter });
  expect(result.code, result.err).toBe(0);
  expect(result.trace[0]).toBe("0.1.10 1 0 gate --all --rerun");
  expect(result.landed).toBe(true);
}, landingTimeout);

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
}, landingTimeout);
