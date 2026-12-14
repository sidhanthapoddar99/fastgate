// Several benchmark servers at once. The fakes keep one folder per server, so every test can say which
// server a command reached. aws.test.ts covers the same commands with one server.
import { afterAll, beforeAll, beforeEach, expect, test } from "bun:test";
import { chmod, exists, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../../..");
const OLD = "i-0unnamed";     // a server with no name, in the middle of a run
let fixture = "", calls = "";

// $MOCK/servers/<id> holds a running server's name; $MOCK/box/<id>/ is its disk.
const AWS = `
echo "aws $*" >> "$MOCK/calls"
args="$*"
wanted() {
  local id name id_is name_is
  id_is=$(grep -oP 'Name=instance-id,Values=\\K\\S+' <<< "$args"); name_is=$(grep -oP 'Name=tag:server,Values=\\K\\S+' <<< "$args")
  for id in $(command ls "$MOCK/servers"); do
    name=$(cat "$MOCK/servers/$id")
    [[ -z $id_is || $id == "$id_is" ]] && [[ -z $name_is || $name == "$name_is" ]] || continue
    jq -nc --arg id "$id" --arg name "$name" --arg at "$(date -u -d '1 hour ago' +%FT%TZ)" '{InstanceId: $id, State: {Name: "running"},
      LaunchTime: $at, PublicIpAddress: "192.0.2.10", BlockDeviceMappings: [{Ebs: {VolumeId: "vol-\\($id)"}}],
      Tags: ([{Key: "project", Value: "fastgate"}, {Key: "hours", Value: "5"}] + if $name == "" then [] else [{Key: "server", Value: $name}] end)}'
  done
}
case "$args" in
  *run-instances*)
    name=$(grep -oP 'Key=server,Value=\\K[^}]+' <<< "$args")
    [[ " \${MOCK_NO_START:-} " != *" $name "* ]] || { echo "InsufficientInstanceCapacity" >&2; exit 254; }
    id=i-0$name$(( $(grep -c run-instances "$MOCK/calls") )); printf '%s' "$name" > "$MOCK/servers/$id"; mkdir -p "$MOCK/box/$id"; echo "$id" ;;
  *get-parameter*) echo ami-fixture ;;
  *describe-security-groups*) echo sg-fixture ;;
  *describe-instance-attribute*) echo terminate ;;
  *Ebs.DeleteOnTermination*) echo True ;;
  *terminate-instances*) rm -f "$MOCK/servers/$(grep -oP -- '--instance-ids \\K\\S+' <<< "$args")" ;;
  *describe-instances*State.Name*text) [[ -e $MOCK/servers/$(grep -oP -- '--instance-ids \\K\\S+' <<< "$args") ]] && echo running || echo terminated ;;
  *describe-instances*) wanted | jq -s '{Reservations: [{Instances: .}]}' ;;
  *describe-volumes*) echo "An error occurred (InvalidVolume.NotFound)" >&2; exit 254 ;;
esac`;
// A run ends at once: well, unless its name is in MOCK_BREAK, or forever when it is in MOCK_HANG.
const SSH = `
id=$(grep -oP 'aws/\\Ki-[^/]+' <<< "$*"); echo "ssh $id \${*: -1}" >> "$MOCK/calls"
box=$MOCK/box/$id runs=$MOCK/box/$id/fastgate-lab/bench/runs
[[ -e $MOCK/servers/$id ]] || { echo "Connection timed out" >&2; exit 255; }
mkdir -p "$runs" "$box/inputs" "$box/.local/bin"
set -- \${*: -1}
run() {
  mkdir -p "$runs/$1/results"; echo "$1" > "$box/current"
  echo '{"event": "start"}' >> "$runs/$1/results/progress.jsonl"
  case "$1" in
    *\${MOCK_BREAK:-none}*) ;;
    *\${MOCK_HANG:-none}*) [[ -e $MOCK/go-on ]] || touch "$box/hangs" ;;
    *) echo '{"event": "done"}' >> "$runs/$1/results/progress.jsonl" ;;
  esac
}
case "$*" in
  *"shutdown --show"*) echo "Shutdown scheduled for Sat 12:00:00 UTC, use 'shutdown -c' to cancel." ;;
  *fastgate-ready*) echo ready ;;
  *"lab.sh has"*) exit 1 ;;
  *"lab.sh idle"*)
    if [[ -n \${MOCK_SLOW_END:-} && -e $box/current && ! -e $box/ended ]]; then touch "$box/ended"; echo "refused: processes of an earlier run" >&2; exit 1; fi
    [[ ! -e $box/hangs ]] || { echo "refused: the plan is running" >&2; exit 1; } ;;
  *"lab.sh push"*)
    [[ " \${MOCK_NO_BUILD:-} " != *" $(cat "$MOCK/servers/$id") "* ]] || { echo "the build failed" >&2; exit 1; }
    if [[ $5 == built ]]; then cp "$box/inputs/fastgate" "$box/.local/bin/"; cp "$box/inputs/build.txt" "$box/fastgate-lab/bench/"
    else
      echo "program of $id" > "$box/.local/bin/fastgate"
      { echo "$4"; echo "fastgate 1"; sha256sum "$box/.local/bin/fastgate"; } > "$box/fastgate-lab/bench/build.txt"
    fi ;;
  *"cat fastgate-lab/bench/build.txt"*) head -n 1 "$box/fastgate-lab/bench/build.txt" 2>/dev/null ;;
  *"lab.sh start"*) run "$4"; cp "$box/inputs/plan.json" "$runs/$4/plan.json" ;;
  *"lab.sh script"*) run "script-$4"; echo "\${*:5}" > "$runs/script-$4/words" ;;
  *"lab.sh stop"*) rm -f "$box/hangs" ;;
  *"lab.sh state"*)
    [[ ! -e $MOCK/go-on || ! -e $box/hangs ]] || { rm "$box/hangs"; echo '{"event": "done"}' >> "$runs/$(cat "$box/current")/results/progress.jsonl"; }
    if [[ -e $box/hangs ]]; then echo "running $(cat "$box/current")"; else echo "idle $(cat "$box/current" 2>/dev/null)"; fi ;;
esac`;
const SCP = `
echo "scp $*" >> "$MOCK/calls"
id=$(grep -oP 'aws/\\Ki-[^/]+' <<< "$*" | head -n 1); files=("\${@:4}")
if [[ \${files[-1]} == fastgate-bench:* ]]; then mkdir -p "$MOCK/box/$id/inputs"; cp "\${files[@]:0:\${#files[@]}-1}" "$MOCK/box/$id/inputs/"
else cp "$MOCK/box/$id/\${files[0]#*:}" "\${files[1]}"; fi`;
const RSYNC = `
echo "rsync $*" >> "$MOCK/calls"
id=$(grep -oP 'aws/\\Ki-[^/]+(?=/ssh-config)' <<< "$*")
[[ " \${MOCK_NO_PULL:-} " != *" $(cat "$MOCK/servers/$id") "* ]] || { echo "broken pipe" >&2; exit 12; }
mkdir -p "$MOCK/box/$id/fastgate-lab/bench/runs"; cp -r "$MOCK/box/$id/fastgate-lab/bench/runs/." "\${*: -1}"`;

beforeAll(async () => {
  await mkdir(join(root, "logs"), { recursive: true });
  fixture = await mkdtemp(join(root, "logs", "fg-aws-fleet-"));
  calls = join(fixture, "calls");
  await mkdir(join(fixture, "bin"));
  for (const [tool, body] of Object.entries({ aws: AWS, ssh: SSH, scp: SCP, rsync: RSYNC })) {
    await writeFile(join(fixture, "bin", tool), `#!/usr/bin/env bash\n[[ "$*" != --version ]] || exit 0\n${body}\n`);
    await chmod(join(fixture, "bin", tool), 0o700);
  }
  for (const folder of ["repos", "configs", "plans"]) await mkdir(join(fixture, "private", folder), { recursive: true });
  await writeFile(join(fixture, "private/pulls.py"), "");
  const secret = join(fixture, "secret");     // a project that is not public, with a checkout of its own
  for (const words of [["init", "-q", secret], ["-C", secret, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--no-verify", "--allow-empty", "-m", "x"]]) {
    expect(Bun.spawnSync(["git", ...words]).exitCode).toBe(0);
  }
  await writeFile(join(fixture, "private/sources.txt"), `secret ${secret}\n`);
  await writeFile(join(fixture, "private/repos/secret.sh"), `COMMIT=${Bun.spawnSync(["git", "-C", secret, "rev-parse", "HEAD"]).stdout}`);
  for (const plan of ["one", "two", "three"]) {
    await writeFile(join(fixture, `${plan}.json`), JSON.stringify([{ repo: "vite", tools: ["vitest"], scenarios: ["cold"], samples: { cold: plan.length } }]));
  }
  await fleetFile(FLEET);
});
afterAll(() => rm(fixture, { recursive: true, force: true }));
beforeEach(async () => {
  for (const path of ["servers", "box", "logs", "go-on"]) await rm(join(fixture, path), { recursive: true, force: true });
  await mkdir(join(fixture, "servers"));
  await writeFile(calls, "");
});

const FLEET = { servers: [
  { name: "east", hours: 2, jobs: [{ plan: "one" }, { script: "pulls.py", args: ["fresh", "--only", "a b"] }] },
  { name: "west", hours: 3, jobs: [{ plan: "two.json" }, { plan: "three" }] },
] };
const fleetFile = (fleet: unknown) => writeFile(join(fixture, "fleet.json"), JSON.stringify(fleet));
const fleetWords = () => ["fleet", join(fixture, "fleet.json"), "--commit", "HEAD", "--to", join(fixture, "logs/out")];

const environment = (env: Record<string, string>) => ({
  PATH: `${join(fixture, "bin")}:${process.env.PATH}`, HOME: process.env.HOME, NO_COLOR: "1", MOCK: fixture,
  LOGS_DIR: join(fixture, "logs"), AWS_POLL_SECONDS: "0", BENCH_AWS_PROFILE: "fixture", BENCH_AWS_REGION: "xx-test-1",
  BENCH_AWS_KEY_NAME: "fixture", BENCH_AWS_KEY_FILE: "/nonexistent/key", BENCH_AWS_DISK_GB: "", BENCH_AWS_HOURS: "",
  BENCH_PRIVATE_DIR: join(fixture, "private"), ...env,
});
async function aws(args: string[], env: Record<string, string> = {}) {
  await writeFile(calls, "");
  const result = Bun.spawnSync(["bash", join(root, "ctl"), "aws", ...args], { cwd: root, env: environment(env) });
  return { code: result.exitCode, out: result.stdout.toString() + result.stderr.toString(), calls: await readFile(calls, "utf8") };
}
const server = async (id: string, name = "") => { await writeFile(join(fixture, "servers", id), name); await mkdir(join(fixture, "box", id), { recursive: true }); };
const running = () => readdir(join(fixture, "servers"));
const count = (text: string, what: RegExp) => (text.match(new RegExp(what, `g${what.flags}`)) ?? []).length;

test("a named server starts beside others, and no name is used twice", async () => {
  await server(OLD);
  const named = await aws(["up", "--name", "east", "--hours", "2"]);
  expect(named.out).toContain("east, i-0east");
  expect(named.code).toBe(0);
  expect(named.calls).toContain("{Key=server,Value=east}]");
  for (const args of [["--name", "east"], [], ["--name", "i-0east"], ["--name", "East"], ["--name", ""]]) {
    const refused = await aws(["up", ...args]);
    expect(refused.code).toBe(1);
    expect(refused.calls).not.toContain("run-instances");
  }
});

test("with several servers, a command that changes one needs its name", async () => {
  await server(OLD);
  await server("i-0a", "east");
  for (const args of [["push", "--commit", "HEAD"], ["run", "public"], ["stop"], ["pull"], ["down", "--force"]]) {
    const result = await aws(args);
    expect(result.code).toBe(1);
    expect(result.out).toContain(`${OLD}  (no name)`);
    expect(result.out).toContain("i-0a  east");
    expect(result.calls).not.toMatch(/ssh|scp|rsync|terminate/);
  }
  for (const args of [["run", "public", "--name", "east"], ["stop", "--name", "east"], ["pull", "--name", "i-0a"], ["down", "--name", "east"]]) {
    const result = await aws(args);
    expect(result.code).toBe(0);
    expect(result.calls).not.toContain(`${OLD}/`);
    expect(result.calls).not.toContain(`ssh ${OLD}`);
  }
  expect(await running()).toEqual([OLD]);
  expect(await exists(join(fixture, "logs/aws/results/east"))).toBe(true);     // a named server's results stay apart
});

test("push sends every private project, or only those it is told", async () => {
  await server("i-0a", "east");
  expect((await aws(["push", "--commit", "HEAD"])).calls).toContain("source-secret");
  expect((await aws(["push", "--commit", "HEAD", "--sources", "other,secret"])).calls).toContain("source-secret");
  expect((await aws(["push", "--commit", "HEAD", "--sources", "other"])).calls).not.toContain("source-secret");
}, 60_000);

test("status shows every server and the sum, or only the one that is named", async () => {
  await server(OLD);
  await server("i-0a", "east");
  const all = await aws(["status"]);
  expect(all.code).toBe(0);
  for (const part of [OLD, "east, i-0a", "2 servers, about $0.93"]) expect(all.out).toContain(part);
  const one = await aws(["status", "--name", "east"]);
  expect(one.out).toContain("east, i-0a");
  expect(one.out).not.toContain(OLD);
  expect(one.out).not.toContain("together");
});

test("down --all ends every server, and one that is busy stays without stopping the others", async () => {
  await server(OLD);
  await writeFile(join(fixture, "box", OLD, "hangs"), "");
  await server("i-0a", "east");
  await server("i-0b", "west");
  const kept = await aws(["down", "--all"]);
  expect(kept.code).toBe(1);
  expect(kept.out).toContain(`not ended, or not proved: ${OLD}`);
  expect(await running()).toEqual([OLD]);
  const forced = await aws(["down", "--all", "--force"]);
  expect(forced.code).toBe(0);
  expect(forced.out).toContain(`vol-${OLD} is gone`);
  expect(await running()).toEqual([]);
  expect((await aws(["down", "--all", "--name", "east"])).code).toBe(1);
});

test("a dry run of a fleet calls neither AWS nor ssh", async () => {
  const result = await aws([...fleetWords(), "--dry-run"]);
  expect(result.calls).toBe("");
  expect(result.out).toContain("run-instances");
  expect(result.out).toContain("terminate-instances");
  expect(result.out).toContain("west: has the fastgate");
  expect(result.code).toBe(0);
}, 60_000);

test("a fleet runs every list, builds once, ends its own servers and leaves another alone", async () => {
  await server(OLD);
  const first = await aws(fleetWords());
  expect(first.out).toContain("every job is finished");
  expect(first.code).toBe(0);
  expect(await running()).toEqual([OLD]);
  expect(first.calls).not.toContain(`ssh ${OLD}`);
  expect(count(first.calls, /lab\.sh push \S+$/m)).toBe(1);
  expect(count(first.calls, /lab\.sh push \S+ built/)).toBe(1);
  expect(count(first.calls, /lab\.sh start/)).toBe(3);
  expect(first.calls).not.toContain("source-secret");         // no plan here measures that project
  const east = join(fixture, "logs/out/east");
  const [box] = (await readdir(east)).filter((name) => name.startsWith("i-"));
  const script = (await readdir(join(east, box))).find((name) => name.startsWith("script-pulls-fresh-"));
  expect(await readFile(join(east, box, script ?? "none", "words"), "utf8")).toBe("pulls.py fresh --only 'a b'\n");
  // Nothing is left to do, so a second start costs nothing.
  const second = await aws(fleetWords());
  expect(second.code).toBe(0);
  expect(second.calls).not.toMatch(/run-instances|terminate/);
}, 60_000);

test("a job that fails stops no other, its results are here before the server ends, and only it runs again", async () => {
  const failed = await aws(fleetWords(), { MOCK_BREAK: "-two" });
  expect(failed.code).toBe(1);
  expect(failed.out).toContain("west: FAILED: two did not finish");
  expect(failed.out).toContain("not everything finished: west.");
  expect(count(failed.calls, /lab\.sh start/)).toBe(3);
  expect(await running()).toEqual([]);
  const order = failed.calls.split("\n").filter((line) => line.includes("i-0west") && /^rsync|terminate-instances/.test(line));
  expect(order.at(-1)).toContain("terminate");
  expect(order.at(-2)).toContain("rsync");
  const again = await aws(fleetWords());
  expect(again.code).toBe(0);
  expect(count(again.calls, /run-instances/)).toBe(1);
  expect(again.calls).not.toMatch(/lab\.sh push \S+$/m);      // the program of the first start is still here
  expect(again.calls.match(/lab\.sh start \S+/g)?.join()).toMatch(/^lab\.sh start \S+-two$/);
}, 60_000);

test("a job waits for what the one before it still ends", async () => {
  const result = await aws(fleetWords(), { MOCK_SLOW_END: "1" });
  expect(result.code).toBe(0);
  expect(count(result.calls, /lab\.sh start/)).toBe(3);
}, 60_000);

test("a server that does not start, or cannot build, stops no other", async () => {
  const none = await aws(fleetWords(), { MOCK_NO_START: "east" });
  expect(none.code).toBe(1);
  expect(none.out).toContain("east: FAILED: it did not start");
  expect(none.out).toContain("west: finished three");
  for (const path of ["logs", "box"]) await rm(join(fixture, path), { recursive: true });
  const unbuilt = await aws(fleetWords(), { MOCK_NO_BUILD: "east" });
  expect(unbuilt.out).toContain("east: FAILED: fastgate is not on the server");
  expect(unbuilt.out).toContain("west: built fastgate");
  expect(await running()).toEqual([]);
}, 60_000);

test("a server whose results cannot be copied is not ended", async () => {
  const result = await aws(fleetWords(), { MOCK_NO_PULL: "west" });
  expect(result.code).toBe(1);
  expect(result.out).toMatch(/west: FAILED: i-0west\S+ still runs/);
  expect((await running()).join()).toMatch(/^i-0west\d+$/);
}, 60_000);

test("an interrupted fleet leaves its servers running, and the next start goes on with them", async () => {
  const cut = Bun.spawn(["bash", join(root, "ctl"), "aws", ...fleetWords()], { cwd: root, env: environment({ MOCK_HANG: "-two" }), stdout: "pipe", stderr: "pipe" });
  for (let round = 0; round < 600 && !(/-two/.test(await readFile(calls, "utf8")) && (await running()).length === 1); round++) await Bun.sleep(50);
  expect((await running()).join()).toMatch(/^i-0west\d+$/);
  const twice = Bun.spawnSync(["bash", join(root, "ctl"), "aws", ...fleetWords()], { cwd: root, env: environment({}) });
  expect(twice.stderr.toString()).toContain("this fleet runs already");
  cut.kill("SIGTERM");
  expect(await cut.exited).toBe(1);
  expect((await running()).length).toBe(1);
  const quiet = await readFile(calls, "utf8");
  await Bun.sleep(300);
  expect(await readFile(calls, "utf8")).toBe(quiet);          // nothing of it is left here
  await writeFile(join(fixture, "go-on"), "");
  const rest = await aws(fleetWords());
  expect(rest.code).toBe(0);
  expect(rest.out).toContain("west: two was finished before");
  expect(rest.calls).not.toMatch(/run-instances|lab\.sh push|lab\.sh start \S+-one/);
  expect(rest.calls).toMatch(/lab\.sh start \S+-three/);
  expect(await running()).toEqual([]);
}, 90_000);

test("a fleet touches no server that it did not start, even one with a name from its file", async () => {
  await server("i-0hand", "east");
  const result = await aws(fleetWords());
  expect(result.code).toBe(1);
  expect(result.out).toContain("east: FAILED: i-0hand has this name and is not of this fleet");
  expect(await running()).toEqual(["i-0hand"]);
}, 60_000);

test("a fleet file with a fault is refused before any server starts", async () => {
  const job = { plan: "one" };
  for (const [servers, why] of [
    [[], "not a list"], [[{ name: "a", hours: 2, jobs: [] }], "no jobs"], [[{ name: "a", hours: 25, jobs: [job] }], "1 to 24"],
    [[{ name: "a", hours: 2, jobs: [job] }, { name: "a", hours: 2, jobs: [job] }], "its own"],
    [[{ name: "a", hours: 2, jobs: [job, job] }], "two jobs"], [[{ name: "a", hours: 2, jobs: [{ plan: "nowhere" }] }], "plans named nowhere"],
    [[{ name: "a", hours: 2, jobs: [{ script: "none.py" }] }], "has no none.py"], [[{ name: "a", hours: 2, jobs: [{ script: "../x.py" }] }], "file name"],
    [[{ name: "a", hours: 2, jobs: [{ ...job, hour: 1 }] }], "unknown hour"],
  ] as const) {
    await fleetFile({ servers });
    const result = await aws(fleetWords());
    expect(result.out).toContain(why);
    expect({ code: result.code, calls: result.calls }).toEqual({ code: 1, calls: "" });
  }
  await fleetFile(FLEET);
}, 60_000);
