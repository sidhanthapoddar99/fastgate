import { afterAll, beforeAll, expect, test } from "bun:test";
import { cp, mkdir, mkdtemp, readdir, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../../..");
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
    `#!/bin/sh\ncase $1 in --version) echo "fastgate ${version}" ;; home) exit 0 ;; *) exit 1 ;; esac\n`, { mode: 0o755 });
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
