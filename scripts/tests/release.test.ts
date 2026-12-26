import { afterAll, beforeAll, expect, test } from "bun:test";
import { cp, exists, mkdir, mkdtemp, readdir, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import { dirname, join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");
let fixture = "";

// The archive install.sh picks on this machine, and the group the release notes name it by.
const arch = { x86_64: "x86_64", amd64: "x86_64", aarch64: "aarch64", arm64: "aarch64" }[run(["uname", "-m"]).out.trim()];
const os = run(["uname", "-s"]).out.trim();
const target = os === "Darwin" ? `${arch}-apple-darwin` : `${arch}-unknown-linux-gnu`;
const family = os === "Darwin" ? "macOS" : "Linux";
const other = os === "Darwin" ? "x86_64-pc-windows-msvc" : "aarch64-apple-darwin";

function run(cmd: string[], cwd = root) {
  const done = Bun.spawnSync(cmd, { cwd, env: { ...process.env, GITHUB_TOKEN: "" } });
  return { code: done.exitCode, out: done.stdout.toString(), err: done.stderr.toString() };
}

const sha = (bytes: Buffer) => createHash("sha256").update(bytes).digest("hex");

// One release in the --from folder, laid out as GitHub's: download/v<version>/ with a fake fastgate for
// each named system and their SHA256SUMS.
async function release(from: string, version: string, systems: string[]) {
  const dir = join(from, "download", `v${version}`), pack = join(fixture, `pack-${version}`);
  await mkdir(dir, { recursive: true });
  await mkdir(pack, { recursive: true });
  await writeFile(join(pack, "fastgate"),
    `#!/bin/sh\ncase $1 in --version) echo "fastgate ${version}" ;; setup) exit 0 ;; *) exit 1 ;; esac\n`, { mode: 0o755 });
  const sums: string[] = [];
  for (const system of systems) {
    const name = `fastgate-${system}.tar.gz`;
    expect(run(["tar", "-czf", join(dir, name), "-C", pack, "fastgate"]).code).toBe(0);
    sums.push(`${sha(await readFile(join(dir, name)))}  ${name}`);
  }
  await writeFile(join(dir, "SHA256SUMS"), sums.join("\n") + "\n");
}

// GitHub's list of releases, newest first: compact, or indented as the API sends it to curl. A version
// written as "0.2.53 draft" or "0.2.53 prerelease" is listed with that flag set.
async function listing(from: string, versions: string[], indent = 0) {
  const list = versions.map((v) => {
    const [version, flag] = v.split(" ");
    // The flags come before the tag, and a nested object holds a tag_name too, so order and depth matter.
    return { draft: flag === "draft", author: { tag_name: "v9.9.9", prerelease: false }, tag_name: `v${version}`,
      prerelease: flag === "prerelease", body: 'a "quoted" {brace} and "draft": true', assets: [] };
  });
  await writeFile(join(from, "list.json"), JSON.stringify(list, null, indent));
}

// GitHub's latest/download/: the files of the release with the Latest badge.
async function latest(from: string, version: string) {
  await mkdir(join(from, "latest"), { recursive: true });
  await cp(join(from, "download", `v${version}`), join(from, "latest", "download"), { recursive: true });
}

async function install(from: string, ...more: string[]) {
  const to = await mkdtemp(join(fixture, "bin-"));
  const done = run(["sh", "install.sh", "--from", `file://${from}`, "--to", to, "--yes", ...more]);
  return { ...done, to };
}

beforeAll(async () => {
  await mkdir(join(root, "logs"), { recursive: true });
  fixture = await mkdtemp(join(root, "logs", "fg-release-"));
});
afterAll(async () => { await rm(fixture, { recursive: true, force: true }); });

test("the newest release without a file for this system sends the installer to the one before", async () => {
  const from = join(fixture, "walk");
  await release(from, "0.2.52", [other]);
  await release(from, "0.2.51", [target, other]);
  await listing(from, ["0.2.52", "0.2.51"], 2);
  const done = await install(from);
  expect(done.err).toBe("");
  expect(done.out).toContain(`fastgate 0.2.52 has no ${family} build; installing 0.2.51`);
  expect(done.out).toContain(`installed fastgate 0.2.51 in ${done.to}`);
});

test("the newest release with a file for this system installs with no word about an older one", async () => {
  const from = join(fixture, "newest");
  await release(from, "0.2.52", [target]);
  await release(from, "0.2.51", [target]);
  await listing(from, ["0.2.51", "0.2.52", "0.2.52-rc.1"]);
  const done = await install(from);
  expect(done.code).toBe(0);
  expect(done.out).not.toContain("has no");
  expect(done.out).toContain("installed fastgate 0.2.52");
});

test("the release the installer falls back to is still checked against its SHA256SUMS", async () => {
  const from = join(fixture, "tampered");
  await release(from, "0.2.52", [other]);
  await release(from, "0.2.51", [target]);
  await listing(from, ["0.2.52", "0.2.51"]);
  await writeFile(join(from, "download", "v0.2.51", `fastgate-${target}.tar.gz`), "not the file the sums name");
  const done = await install(from);
  expect(done.code).toBe(1);
  expect(done.err).toContain(`fastgate-${target}.tar.gz is not the file the release names`);
  expect(await readdir(done.to)).toEqual([]);
});

test("a version with no file for this system fails plainly, and installs nothing older", async () => {
  const from = join(fixture, "pinned");
  await release(from, "0.2.52", [other]);
  await release(from, "0.2.51", [target]);
  await listing(from, ["0.2.52", "0.2.51"]);
  const done = await install(from, "--version", "0.2.52");
  expect(done.code).toBe(1);
  expect(done.err).toContain(`fastgate 0.2.52 has no ${family} build`);
  expect(await readdir(done.to)).toEqual([]);
  expect((await install(from, "--version", "0.2.51")).out).toContain("installed fastgate 0.2.51");
});

test("a newest release without SHA256SUMS is passed over, as is one with no folder", async () => {
  const from = join(fixture, "nosums");
  await release(from, "0.2.53", [target]);
  await rm(join(from, "download", "v0.2.53", "SHA256SUMS"));
  await release(from, "0.2.51", [target]);
  await listing(from, ["0.2.53", "0.2.52", "0.2.51"]);
  const done = await install(from);
  expect(done.err).toBe("");
  expect(done.out).not.toContain("has no");
  expect(done.out).toContain("installed fastgate 0.2.51");
});

test("a draft or a prerelease at the top of the list is never installed or named", async () => {
  const from = join(fixture, "drafts");
  await release(from, "0.2.54", [target]);
  await release(from, "0.2.53", [target]);
  await release(from, "0.2.52", [other]);
  await release(from, "0.2.51", [target]);
  await listing(from, ["0.2.54 draft", "0.2.53 prerelease", "0.2.52", "0.2.51"]);
  const done = await install(from);
  expect(done.err).toBe("");
  expect(done.out).toContain(`fastgate 0.2.52 has no ${family} build; installing 0.2.51`);
  expect(done.out).toContain("installed fastgate 0.2.51");
});

test("the Latest release with a file for this system installs without listing the releases", async () => {
  const from = join(fixture, "latest");
  await release(from, "0.2.52", [target]);
  await latest(from, "0.2.52");
  const done = await install(from);
  expect(done.err).toBe("");
  expect(done.out).toContain("installed fastgate 0.2.52");
});

// GitHub's answers for the releases in `from`: latest/download/<file> redirects to the release's own
// address, which redirects to a store whose address names no version. `newest` says which release has
// the Latest badge for each request, and `named` whether the first redirect tells its version.
function github(from: string, newest: () => string, named = true) {
  const stored: string[] = [], asked: string[] = [];
  const server = Bun.serve({
    port: 0, hostname: "127.0.0.1",
    fetch(request) {
      const path = new URL(request.url).pathname;
      asked.push(path);
      const store = (file: string) => Response.redirect(`${server.url}store/${stored.push(file) - 1}?name=x`, 302);
      const [, latest] = path.match(/^\/latest\/download\/(.+)$/) ?? [];
      if (latest) {
        const file = `download/v${newest()}/${latest}`;
        return named ? Response.redirect(`${server.url}${file}`, 302) : store(file);
      }
      const [, id] = path.match(/^\/store\/(\d+)$/) ?? [];
      return id ? new Response(Bun.file(join(from, stored[Number(id)]!))) : store(path.slice(1));
    },
  });
  return { server, asked, url: `${server.url}`.replace(/\/$/, "") };
}

// The installer beside a server in this process, so it must not block it.
async function installFrom(url: string, ...more: string[]) {
  const to = await mkdtemp(join(fixture, "bin-"));
  const child = Bun.spawn(["sh", "install.sh", "--from", url, "--to", to, "--yes", ...more],
    { cwd: root, env: { ...process.env, GITHUB_TOKEN: "" }, stdout: "pipe", stderr: "pipe" });
  const [out, err, code] = await Promise.all(
    [new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited]);
  return { code, out, err, to, files: await readdir(to) };
}

test("the newest release's version is read through GitHub's two redirects", async () => {
  const from = await mkdtemp(join(fixture, "redirects-"));
  await release(from, "0.2.52", [target]);
  const { server, url } = github(from, () => "0.2.52");
  const done = await installFrom(url).finally(() => server.stop(true));
  expect(done.err).toBe("");
  expect(done.out).toContain(`Installing fastgate 0.2.52 for ${family}`);
  expect(done.out).toContain("installed fastgate 0.2.52");
  expect(done.out).not.toContain("could not");
});

test("a newest release whose program is another version is refused, and nothing is installed", async () => {
  const from = await mkdtemp(join(fixture, "other-program-"));
  await release(from, "0.2.51", [target]);
  await cp(join(from, "download", "v0.2.51"), join(from, "download", "v0.2.52"), { recursive: true });
  const { server, url } = github(from, () => "0.2.52");
  const done = await installFrom(url).finally(() => server.stop(true));
  expect(done.code).toBe(1);
  expect(done.err).toContain("the release holds fastgate 0.2.51, not 0.2.52");
  expect(done.files).toEqual([]);
});

test("a newest release whose version cannot be read still installs, and says what it did not check", async () => {
  const from = await mkdtemp(join(fixture, "unnamed-"));
  await release(from, "0.2.52", [target]);
  const { server, url } = github(from, () => "0.2.52", false);
  const done = await installFrom(url).finally(() => server.stop(true));
  expect(done.code).toBe(0);
  expect(done.out).toContain("SHA-256 matches the release");
  expect(done.out).toContain("could not read the newest release's version, so it was not checked against the program's");
  expect(done.out).toContain("installed fastgate 0.2.52");
});

test("a release published during an install does not mix with the one it started on", async () => {
  const from = await mkdtemp(join(fixture, "published-"));
  for (const version of ["0.2.51", "0.2.52"]) await release(from, version, [target]);
  let asked = 0;
  const { server, url } = github(from, () => (asked++ ? "0.2.52" : "0.2.51"));
  const done = await installFrom(url).finally(() => server.stop(true));
  expect(done.err).toBe("");
  expect(done.out).toContain("installed fastgate 0.2.51");
});

test("a Latest release without SHA256SUMS sends the installer to the list, not to an error", async () => {
  const from = join(fixture, "latest-nosums");
  await release(from, "0.2.52", [target]);
  await latest(from, "0.2.52");
  await rm(join(from, "latest", "download", "SHA256SUMS"));
  await release(from, "0.2.51", [target]);
  await listing(from, ["0.2.51"]);
  const done = await install(from);
  expect(done.err).toBe("");
  expect(done.out).toContain("installed fastgate 0.2.51");
});

test("with no tool to take a SHA-256 the install stops and says so", async () => {
  const from = join(fixture, "nosum-tool"), bin = join(fixture, "bare-bin");
  await release(from, "0.2.52", [target]);
  await latest(from, "0.2.52");
  await mkdir(bin, { recursive: true });
  for (const tool of ["sh", "curl", "awk", "grep", "sed", "sort", "cut", "tar", "gzip", "mktemp", "mkdir", "cp", "chmod",
    "mv", "rm", "uname", "ldd", "cat", "env"]) {
    const found = run(["sh", "-c", `command -v ${tool}`]).out.trim();
    if (found) await symlink(found, join(bin, tool));
  }
  const to = await mkdtemp(join(fixture, "bin-"));
  const done = Bun.spawnSync([join(bin, "sh"), "install.sh", "--from", `file://${from}`, "--to", to, "--yes"],
    { cwd: root, env: { PATH: bin, HOME: fixture } });
  const err = done.stderr.toString();
  expect(done.exitCode).toBe(1);
  expect(err).toContain("neither sha256sum nor shasum is here");
  expect(err).not.toContain("its SHA-256 is");
});

test("no release with a file for this system is an error", async () => {
  const from = join(fixture, "none");
  await release(from, "0.2.52", [other]);
  await listing(from, ["0.2.52"]);
  const done = await install(from);
  expect(done.code).toBe(1);
  expect(done.err).toContain(`no release of fastgate has a file for ${target}`);
});

// groups.sh: the six archives of a run, the try marks, and what ships.
const SIX = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "x86_64-apple-darwin", "aarch64-apple-darwin",
  "x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc"];
const archive = (t: string) => `fastgate-${t}.${t.includes("windows") ? "zip" : "tar.gz"}`;

async function run_groups(name: string, built: string[], tried: string[], stale: string[] = []) {
  const dir = join(fixture, name);
  await mkdir(join(dir, "built"), { recursive: true });
  await mkdir(join(dir, "tried"), { recursive: true });
  for (const t of built) await writeFile(join(dir, "built", archive(t)), `bytes of ${t}`);
  for (const t of tried) await writeFile(join(dir, "tried", t), sha(Buffer.from(`bytes of ${t}`)) + "\n");
  for (const t of stale) await writeFile(join(dir, "tried", t), sha(Buffer.from("an earlier build")) + "\n");
  const done = run(["bash", "scripts/release/groups.sh", join(dir, "built"), join(dir, "tried"), join(dir, "out")]);
  const files = done.code === 0 ? (await readdir(join(dir, "out", "files"))).sort() : [];
  const notes = done.code === 0 ? await readFile(join(dir, "out", "systems.md"), "utf8") : "";
  const sums = files.includes("SHA256SUMS") ? await readFile(join(dir, "out", "files", "SHA256SUMS"), "utf8") : "";
  return { ...done, files, notes, sums };
}

test("every group that built and passed its tries ships", async () => {
  const done = await run_groups("all", SIX, SIX);
  expect(done.out).toBe("any=true\n");
  expect(done.files).toEqual([...SIX.map(archive), "SHA256SUMS"].sort());
  expect(done.notes).toContain("This version covers Linux, macOS, Windows, each on x86_64 and arm64.");
  expect(done.notes).not.toContain("stays on");
});

test("a group with one failed try stays behind, and the sums name only what ships", async () => {
  const done = await run_groups("windows", SIX, SIX.filter((t) => t !== "aarch64-pc-windows-msvc"));
  expect(done.out).toBe("any=true\n");
  expect(done.files.filter((f) => f.includes("windows"))).toEqual([]);
  expect(done.sums.trim().split("\n").length).toBe(4);
  expect(done.sums).not.toContain("windows");
  expect(done.notes).toContain("This version covers Linux, macOS, each on x86_64 and arm64.");
  expect(done.notes).toContain("Windows stays on an earlier version, because `try aarch64-pc-windows-msvc` failed.");
});

test("a failed build and a mark for other bytes both keep their group back, with the job named", async () => {
  const done = await run_groups("mixed", SIX.filter((t) => t !== "x86_64-apple-darwin"),
    SIX.filter((t) => !t.includes("darwin") && t !== "aarch64-unknown-linux-gnu"), ["aarch64-unknown-linux-gnu"]);
  expect(done.files).toEqual([...SIX.filter((t) => t.includes("windows")).map(archive), "SHA256SUMS"].sort());
  expect(done.notes).toContain("Linux stays on an earlier version, because `try aarch64-unknown-linux-gnu` failed.");
  expect(done.notes).toContain(
    "macOS stays on an earlier version, because `build x86_64-apple-darwin` and `try aarch64-apple-darwin` failed.");
});

test("no group passing ships nothing", async () => {
  const done = await run_groups("none", [], []);
  expect(done.out).toBe("any=false\n");
  expect(done.files).toEqual([]);
  expect(done.notes).toContain("This version covers no system.");
});

test("an archive among the marks, or an output folder with files in it, stops the sorting", async () => {
  const dir = join(fixture, "crossed");
  await mkdir(join(dir, "tried"), { recursive: true });
  await writeFile(join(dir, "tried", archive(SIX[0])), "x");
  let done = await run_groups("crossed", [], []);
  expect(done.code).toBe(1);
  expect(done.err).toContain("is not a file of the six systems");
  await mkdir(join(fixture, "reused", "out", "files"), { recursive: true });
  await writeFile(join(fixture, "reused", "out", "files", "fastgate-left.tar.gz"), "from an earlier run");
  done = await run_groups("reused", SIX, SIX);
  expect(done.code).toBe(1);
  expect(done.err).toContain("is not empty");
});

test("a file the six systems do not name stops the sorting", async () => {
  const done = await run_groups("stray", [...SIX, "riscv64gc-unknown-linux-gnu"], SIX);
  expect(done.code).toBe(1);
  expect(done.err).toContain("is not a file of the six systems");
});

// The release workflow's checks: every one on every tag, in jobs that hold no write token, before publish.
type Shard = { shard: string; tests: string };
const workflow = Bun.YAML.parse(await Bun.file(join(root, ".github/workflows/release-fastgate.yml")).text()) as {
  jobs: Record<string, { needs?: string | string[]; if?: string; permissions?: Record<string, string>; steps: { "working-directory"?: string; run?: string; env?: Record<string, string>; with?: Record<string, string> }[]; strategy?: { matrix: { include: Shard[] } } }>;
};
const GATE_JOBS = ["gate-static", "gate-tests", "gate-live", "macos-tests", "gate"];
const needs = (job: string) => [workflow.jobs[job].needs ?? []].flat();
const SHARDS = workflow.jobs["gate-tests"].strategy!.matrix.include;
const words = (shard: Shard) => shard.tests.trim().split(/\s+/);

test("the Windows try jobs exercise install.ps1 and self-update in PowerShell", () => {
  const steps = workflow.jobs.try.steps;
  const win = steps.find((s) => (s.run ?? "").includes("try-windows.ps1"));
  expect(win).toBeDefined();
  expect((win as { if?: string }).if).toBe("runner.os == 'Windows'");
  expect((win as { shell?: string }).shell).toBe("powershell");
});

test("the gate jobs run on every tag, a test tag too, and start beside the builds", () => {
  for (const job of GATE_JOBS) {
    expect(workflow.jobs[job]).toBeDefined();
    expect(workflow.jobs[job].if ?? "").not.toContain("ref_name");
  }
  for (const job of ["gate-static", "gate-tests", "gate-live", "macos-tests"]) expect(needs(job)).toEqual(["plan"]);
  expect(needs("gate")).toEqual(["gate-static", "gate-tests", "gate-live"]);
});

test("publish needs every gate job and the macOS tests, or a test release that passed whole", () => {
  for (const job of ["gate", "macos-tests"]) {
    expect(needs("publish")).toContain(job);
    expect(workflow.jobs.publish.if).toContain(`needs.${job}.result == 'success'`);
  }
  expect(JSON.stringify(workflow.jobs.publish)).not.toContain("checks.sh");
  // The one other way to a release, and only a release takes it.
  expect(workflow.jobs.publish.if).toContain("(needs.plan.outputs.tested_run != '' || (");
  const plan = workflow.jobs.plan.steps.find((step) => (step.run ?? "").includes("tested.sh"))!.run!;
  expect(plan).toMatch(/if \[\[ \$GITHUB_REF_NAME == "\$tag" \]\]; then\n\s+bash scripts\/release\/tested\.sh/);
});

test("nothing is built, tried or checked again when a test release passed on the commit", () => {
  const jobs = Object.keys(workflow.jobs).filter((job) => !["plan", "publish", "gate"].includes(job));
  expect(jobs.length).toBeGreaterThan(6);
  for (const job of jobs) expect(workflow.jobs[job].if).toContain("needs.plan.outputs.tested_run == ''");
});

const COMMIT = "a".repeat(40);
type Run = { id: number; head_branch: string; head_sha?: string; event?: string; conclusion?: string };
type Files = { name: string; expired?: boolean; created_at?: string };

// What tested.sh prints when GitHub lists these runs, each with these files.
async function tested(runs: Run[], files: Record<number, Files[]>, down = false) {
  const api = Bun.serve({
    port: 0,
    fetch(request) {
      const { pathname } = new URL(request.url);
      if (down) return new Response("", { status: 404 });
      const run = pathname.match(/\/runs\/(\d+)\/artifacts$/);
      if (run) {
        const kept = files[Number(run[1])].map((file) => ({ expired: false, created_at: "2026-01-01T00:00:00Z", ...file }));
        return Response.json({ artifacts: kept });
      }
      expect(pathname).toBe("/repos/acme/tool/actions/workflows/release.yml/runs");
      return Response.json({ workflow_runs: runs.map((run) => ({ head_sha: COMMIT, event: "push", conclusion: "success", ...run })) });
    },
  });
  const done = Bun.spawn(["bash", "scripts/release/tested.sh", "acme/tool", "release.yml", "v1.2.0", COMMIT], {
    cwd: root, stdout: "pipe", stderr: "pipe", env: { ...process.env, GITHUB_API_URL: `http://localhost:${api.port}`, GH_TOKEN: "" },
  });
  const [out, err, code] = [await new Response(done.stdout).text(), await new Response(done.stderr).text(), await done.exited];
  await api.stop(true);
  expect(code).toBe(0);
  return { out, err };
}
const NONE = "tested_run=\ntested_files=\n";

test("a release takes the files of a test release that passed on its commit, the newest it kept", async () => {
  const kept = [
    { name: "release-1", created_at: "2026-01-01T00:00:00Z" }, { name: "release-2", created_at: "2026-01-02T00:00:00Z" },
    { name: "release-3", expired: true, created_at: "2026-01-03T00:00:00Z" }, { name: "release-notes", created_at: "2026-01-04T00:00:00Z" },
  ];
  const done = await tested([{ id: 7, head_branch: "v1.2.0-rc.1" }], { 7: kept });
  expect(done.out).toBe("tested_run=7\ntested_files=release-2\n");
});

test("another commit, another version, the release itself and a run that no push started do not count", async () => {
  const files = [{ name: "release-1" }];
  const others: Run[] = [
    { id: 1, head_branch: "v1.2.0-rc.1", head_sha: "b".repeat(40) }, { id: 2, head_branch: "v1.2.01-rc.1" },
    { id: 3, head_branch: "v1.2.0" }, { id: 4, head_branch: "v1.2.0-rc.2", event: "workflow_dispatch" },
    { id: 5, head_branch: "v1.2.0-rc.3", conclusion: "failure" },
  ];
  expect((await tested(others, Object.fromEntries(others.map((run) => [run.id, files])))).out).toBe(NONE);
});

test("a test release whose files are gone, and a GitHub that does not answer, mean a new build", async () => {
  expect((await tested([{ id: 7, head_branch: "v1.2.0-rc.1" }], { 7: [{ name: "release-1", expired: true }] })).out).toBe(NONE);
  const down = await tested([], {}, true);
  expect(down.out).toBe(NONE);
  expect(down.err).toContain("GitHub did not say which runs passed");
});

test("the gate jobs can only read, and no token or secret reaches them", () => {
  for (const job of GATE_JOBS) {
    expect(workflow.jobs[job].permissions).toEqual({ contents: "read" });
    const text = JSON.stringify(workflow.jobs[job]);
    for (const word of ["secrets.", "github.token", "GH_TOKEN", "GITHUB_TOKEN"]) expect(text).not.toContain(word);
  }
});

// The release judges itself with the tools, never with fastgate, so a fastgate bug cannot pass it.
test("the gate jobs run every check through the tools, and never fastgate", () => {
  const runs = GATE_JOBS.flatMap((job) => workflow.jobs[job].steps.map((s) => s.run ?? "")).join("\n");
  const statics = runs.match(/checks\.sh ((?:fmt|clippy|typecheck|check| )+)/)![1].trim().split(/\s+/);
  expect(statics).toEqual(["fmt", "clippy", "typecheck", "check"]);
  expect(runs).toContain("checks.sh test ");
  expect(runs).toContain("checks.sh live ");
  expect(runs).not.toMatch(/\bfastgate (run|gate)\b|\.\/ctl gate/);
});

// A named shard runs the tests whose names hold one of its --only filters; rest skips every such
// filter. A skip no shard runs would leave its tests unrun, and a filter rest does not skip would run
// its tests twice, so the two lists must be the same.
test("rest skips exactly the filters the named shards run, and every shard has filters of one kind", () => {
  const names = SHARDS.map((s) => s.shard);
  expect(new Set(names).size).toBe(names.length);
  expect(names.filter((n) => n === "rest")).toEqual(["rest"]);
  const pairs = (shard: Shard) => {
    const w = words(shard);
    expect(w.length % 2).toBe(0);
    return Array.from({ length: w.length / 2 }, (_, i) => [w[2 * i], w[2 * i + 1]]);
  };
  const filters: string[] = [];
  for (const shard of SHARDS.filter((s) => s.shard !== "rest")) {
    for (const [flag, filter] of pairs(shard)) {
      expect(flag).toBe("--only");
      expect(filter).not.toStartWith("-");
      filters.push(filter);
    }
    expect(pairs(shard).length).toBeGreaterThan(0);
  }
  expect(new Set(filters).size).toBe(filters.length);
  const rest = pairs(SHARDS.find((s) => s.shard === "rest")!);
  for (const [flag] of rest) expect(flag).toBe("--skip");
  expect(rest.map(([, skip]) => skip).sort()).toEqual([...filters].sort());
});

test("the static gate lets the toolchain file select its cross targets despite mise's override", () => {
  const steps = workflow.jobs["gate-static"].steps;
  const pin = steps.find((s) => s.run?.includes("rustup toolchain install"));
  expect(pin?.["working-directory"]).toBe("fastgate");
  expect(pin?.run?.trim()).toBe("env -u RUSTUP_TOOLCHAIN rustup toolchain install");
});

test("the test shards install the pinned toolchain, and tee keeps a failing gate red", () => {
  const steps = workflow.jobs["gate-tests"].steps;
  expect(steps.some((s) => (s.run ?? "").trim() === "rustup toolchain install")).toBe(true);
  for (const job of ["gate-static", "gate-tests", "gate-live", "macos-tests"]) {
    const tees = workflow.jobs[job].steps.filter((s) => (s.run ?? "").includes("| tee"));
    expect(tees.length).toBe(1);
    for (const s of tees) expect(s.run!).toContain("set -o pipefail");
  }
});

// checks.sh test --only and --skip against a stand-in for cargo, which prints the arguments it got and
// one libtest result line with `passed` passing tests. checks.sh runs only on a clean checkout of the
// commit it is given, so it runs in a small repository of its own: the scripts it needs, committed.
const fake_cargo = (passed: number) => `#!/usr/bin/env bash
printf 'cargo-args:'; printf ' [%s]' "$@"; printf '\\n'
printf 'graph-seeds: %s\\n' "$FG_GRAPH_SEEDS"
printf 'test result: ok. ${passed} passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s\\n'
`;

// A stand-in for `systemd-run --user --scope … -- <command>`: it runs the command after `--`. One
// that `fails` refuses the scope, as a user manager without a bus or one that refuses the unit
// would. checks.sh hands its tools a bare environment, so the choice is written into the stand-in.
const fake_systemd_run = (fails: boolean) => `#!/usr/bin/env bash
while (( $# )) && [[ $1 != -- ]]; do shift; done
shift
if ${fails}; then
  echo "Failed to start transient scope unit: Unit run-fixture.scope was already loaded" >&2
  exit 1
fi
exec "$@"
`;

const NODE_TOOLS = ["vitest", "jest", "typescript"];
const live = () => join(fixture, "home/.cache/live-tools");
let checkout: { dir: string; head: string } | undefined;
async function checks_repo() {
  if (checkout) return checkout;
  const dir = await mkdtemp(join(fixture, "checks-"));
  for (const part of ["scripts/common", "scripts/config", "scripts/worktree", "scripts/release/checks.sh",
    "scripts/release/live-tests.sh"]) {
    await cp(join(root, part), join(dir, part), { recursive: true });
  }
  for (const pin of ["mise.toml", "pytest/requirements.txt",
    ...NODE_TOOLS.flatMap((tool) => [`${tool}/package.json`, `${tool}/package-lock.json`])]) {
    const file = join(dir, "fastgate/live-tools", pin);
    await mkdir(dirname(file), { recursive: true });
    await writeFile(file, `${pin}\n`);
  }
  await writeFile(join(dir, ".gitignore"), "target/\n");
  const git = (...args: string[]) => {
    const done = run(["git", "-c", "user.name=t", "-c", "user.email=t@t", ...args], dir);
    expect(done.code).toBe(0);
    return done.out.trim();
  };
  git("init", "-q");
  git("add", "-A");
  git("commit", "-q", "-m", "checks");
  checkout = { dir, head: git("rev-parse", "HEAD") };
  return checkout;
}

// checks.sh with these stand-ins, and with `more` of them by name.
async function fake_checks(args: string[], cargo: string, scope_fails = false, more: Record<string, string> = {}) {
  const repo = await checks_repo();
  const bin = await mkdtemp(join(fixture, "cargo-"));
  const tools = { cargo, "systemd-run": fake_systemd_run(scope_fails), ...more };
  for (const [name, text] of Object.entries(tools)) await writeFile(join(bin, name), text, { mode: 0o755 });
  const done = Bun.spawnSync(["bash", "scripts/release/checks.sh", ...args], { cwd: repo.dir,
    env: { PATH: `${bin}:${process.env.PATH}`, HOME: join(fixture, "home"), RELEASE_SHA: repo.head } });
  return { code: done.exitCode, out: done.stdout.toString() + done.stderr.toString() };
}
const fake_test = (args: string[], passed = 1, scope_fails = false) =>
  fake_checks(["test", ...args], fake_cargo(passed), scope_fails);

test("a shard's filters reach libtest as filters and skips after cargo's own flags", async () => {
  const done = await fake_test(["--only", "a::", "--only", "b::", "--skip", "a::slow"]);
  expect(done.out).toContain("cargo-args: [test] [--workspace] [--locked] [--no-fail-fast] [--] [a::] [b::] [--skip] [a::slow]");
  expect(done.code).toBe(0);
  for (const shard of SHARDS) {
    const each = await fake_test(words(shard));
    expect(each.out).toContain(`[--no-fail-fast] [--] ${words(shard).filter((w) => w !== "--only").map((w) => `[${w}]`).join(" ")}`);
    expect(each.code).toBe(0);
  }
});

test("a filtered run with no passing test fails, and so do a filter that looks like a flag and a word that is not a filter", async () => {
  const empty = await fake_test(["--skip", "a::"], 0);
  expect(empty.out).toContain("matched no passing test");
  expect(empty.code).toBe(1);
  const flag = await fake_test(["--only", "--skip"]);
  expect(flag.out).toContain("--only needs a test name filter that does not start with -");
  expect(flag.code).not.toBe(0);
  const changed = await fake_test(["--only", "a::", "--changed"]);
  expect(changed.out).toContain("--changed is not --only or --skip");
  expect(changed.code).not.toBe(0);
});

test("a test scope that systemd refuses could not run, and never reads as a failed test", async () => {
  const done = await fake_test(["--only", "a::"], 1, true);
  expect(done.out).toContain("Failed to start transient scope unit");
  expect(done.out).toContain("systemd-run --user could not start one");
  expect(done.out).not.toContain("cargo-args:");
  expect(done.code).toBe(3);
});

test("a release plays every seed of the run graph's random tests", async () => {
  expect((await fake_test(["--only", "a::"])).out).toContain("graph-seeds: all\n");
});

// live-tests.sh as the release starts it, with stand-ins for mise, npm, Python and cargo. The one for
// cargo passes `passed` tests in the program of each package, and shows the tools that it was given.
async function fake_live(passed: Record<string, number>, npm = "mkdir node_modules") {
  const cargo = `#!/usr/bin/env bash
printf 'cargo-args: %s\\n' "$*"
for tool in "$FG_PYTEST_PYTHON" "$FG_EVENTS_PYTHON" "$FG_WEB_VITEST" "$FG_EVENTS_VITEST" "$FG_RETRY_VITEST_MODULES" \\
  "$FG_WEB_JEST" "$FG_EVENTS_JEST" "$FG_WEB_TSC"; do [[ -e $tool ]] || echo "not there: $tool"; done
case $5 in fastgate-run) n=${passed["fastgate-run"]} ;; *) n=${passed.fastgate} ;; esac
printf 'test result: ok. %s passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s\\n' "$n"
`;
  return await fake_checks(["live"], cargo, false, {
    mise: '#!/bin/sh\n[ "$1" != env ] || echo "export LIVE_TOOLS=here"\n',
    npm: `#!/bin/sh\necho "npm in \${PWD##*/}"\n[ -f package.json ] && [ -f package-lock.json ] && ${npm}\n`,
    python3: '#!/bin/sh\ncase $2 in venv) mkdir bin && : > bin/python ;; pip) echo "pip $*" ;; esac\n',
  });
}

test("the tests with real tools get every pinned one, and a second run installs none again", async () => {
  await rm(live(), { recursive: true, force: true });
  const first = await fake_live({ "fastgate-run": 2, fastgate: 3 });
  expect(first.out).not.toContain("not there");
  expect(first.out).toMatch(/cargo-args: test --locked --no-fail-fast -p fastgate-run --lib -- --ignored --skip /);
  expect(first.out).toMatch(/cargo-args: test --locked --no-fail-fast -p fastgate --test integration -- --ignored --skip /);
  for (const tool of NODE_TOOLS) expect(first.out).toMatch(new RegExp(`npm in ${tool}-\\d+\n`));
  expect(first.out).toContain("--require-hashes");
  expect(first.code).toBe(0);
  const second = await fake_live({ "fastgate-run": 2, fastgate: 3 });
  expect(second.out).not.toContain("npm in ");
  expect(second.out).not.toContain("--require-hashes");
  expect(second.code).toBe(0);
});

// fastgate passes over an active Python environment inside another checkout, so one in this checkout
// would leave each sample without pytest.
test("the packages of the tests with real tools lie outside the checkout", async () => {
  const { dir } = await checks_repo();
  await fake_live({ "fastgate-run": 2, fastgate: 3 });
  expect((await readdir(live())).map((name) => name.replace(/-\d+$/, "")).sort()).toEqual(["jest", "pytest", "typescript", "vitest"]);
  expect(await exists(join(dir, "fastgate/target"))).toBe(false);
});

test("a test program that ran none of the tests with real tools fails, and a tool that is missing could not run", async () => {
  const none = await fake_live({ "fastgate-run": 0, fastgate: 3 });
  expect(none.out).toContain("a test program passed none of these tests");
  expect(none.code).toBe(1);
  await rm(live(), { recursive: true, force: true });
  const missing = await fake_live({ "fastgate-run": 2, fastgate: 3 }, "false");
  expect(missing.out).toContain("a pinned tool of fastgate/live-tools/ could not be installed");
  expect(missing.out).not.toContain("cargo-args:");
  expect(missing.code).toBe(3);
});

// macos-tests.sh against a stand-in for cargo, which passes one test for each filter it got but the
// one named `gone`, and one test when it got none, each `times` over; a package named in `red` fails.
async function fake_macos(gone = "", red = "", times = 1) {
  const bin = await mkdtemp(join(fixture, "mac-"));
  await writeFile(join(bin, "cargo"), `#!/usr/bin/env bash
printf 'cargo-args: %s\\n' "$*"
package=$5
while [[ $1 != -- ]]; do shift; done; shift
(( $# )) || set -- any
for filter; do [[ $filter == "${gone}" ]] || yes "test $filter::one ... ok" | head -n ${times}; done
[[ $package != "${red}" ]]
`, { mode: 0o755 });
  const done = Bun.spawnSync(["bash", "scripts/release/macos-tests.sh"], { cwd: root,
    env: { PATH: `${bin}:${process.env.PATH}`, HOME: process.env.HOME! } });
  return { code: done.exitCode, out: done.stdout.toString() + done.stderr.toString() };
}

test("the macOS tests pass only when every group passed and every filter ran a test", async () => {
  const green = await fake_macos();
  expect(green.code).toBe(0);
  expect(green.out).toContain("-p fastgate --test integration --");
  const gone = await fake_macos("process::capture");
  expect(gone.code).toBe(1);
  expect(gone.out).toContain("no test passed for 'process::capture' in -p fastgate-exec --lib");
  const red = await fake_macos("", "fastgate-exec");
  expect(red.code).toBe(1);
  // More passing tests than a pipe holds are still found.
  expect((await fake_macos("", "", 20_000)).code).toBe(0);
  // A failed group does not hide the others.
  expect(red.out).toContain("-p fastgate --test integration --");
});

// The shards rest on libtest: under `-- <filters>` a test runs when its name holds one of them, and
// under `-- --skip <filter>…` when it holds none, in unit tests, integration tests and doctests alike,
// whatever libtest prints after a name. A workspace with each kind shows that the shards' union is
// the whole run.
test("named shards and rest together run every test of a real workspace once, doctests included", async () => {
  const ws = await mkdtemp(join(fixture, "ws-"));
  await mkdir(join(ws, "a/src"), { recursive: true });
  await mkdir(join(ws, "a/tests"), { recursive: true });
  await writeFile(join(ws, "Cargo.toml"), '[workspace]\nmembers = ["a"]\nresolver = "3"\n');
  await writeFile(join(ws, "a/Cargo.toml"), '[package]\nname = "a"\nversion = "0.1.0"\nedition = "2024"\n');
  await writeFile(join(ws, "a/src/lib.rs"), [
    "/// ```", "/// assert_eq!(a::add(1, 2), 3);", "/// ```", "pub fn add(x: i32, y: i32) -> i32 { x + y }",
    "pub mod runners {", "    /// ```compile_fail", '    /// let x: i32 = "no";', "    /// ```", "    pub fn go() {}",
    "    #[cfg(test)] mod tests { #[test] fn one() {} #[test] #[should_panic] fn panics() { panic!() } }", "}",
    "pub mod execution { #[cfg(test)] mod tests { #[test] fn two() {} #[test] #[ignore] fn slow() {} } }", ""].join("\n"));
  await writeFile(join(ws, "a/tests/it.rs"), "mod runners { #[test] fn three() {} }\nmod analysis { #[test] fn four() {} }\n");
  const ran = (args: string[]) => {
    const done = Bun.spawnSync(["cargo", "test", "--workspace", "--no-fail-fast", "--", ...args],
      { cwd: ws, env: { ...process.env, CARGO_TARGET_DIR: join(ws, "target"), CARGO_TERM_COLOR: "never" } });
    expect(done.exitCode).toBe(0);
    return [...done.stdout.toString().matchAll(/^test (.+) \.\.\. ok$/gm)].map((m) => m[1]);
  };
  const whole = ran([]);
  expect(whole.length).toBe(7);
  const named = [["runners::"], ["execution::"]];
  const parts = [...named.map((filters) => ran(filters)), ran(named.flat().flatMap((f) => ["--skip", f]))];
  for (const part of parts) expect(part.length).toBeGreaterThan(0);
  expect(parts.flat().sort()).toEqual([...whole].sort());
}, 180_000);
