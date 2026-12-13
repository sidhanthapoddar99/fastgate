import { afterAll, beforeAll, beforeEach, expect, test } from "bun:test";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../../..");
const ID = "i-0fixture";
let fixture = "", calls = "";

// The fake aws answers from MOCK_* values and logs every call. An instance is "up" once the file `up` exists.
const AWS = `
echo "aws $*" >> "$MOCK/calls"
args="$*"
tag=\${MOCK_TAG:-fastgate}
instances() {
  [[ -e $MOCK/up ]] || { echo '{"Reservations":[]}'; return; }
  printf '{"Reservations":[{"Instances":[{"InstanceId":"${ID}","State":{"Name":"running"},"LaunchTime":"%s","PublicIpAddress":"192.0.2.10","Tags":[{"Key":"project","Value":"%s"},{"Key":"hours","Value":"5"}],"BlockDeviceMappings":[{"Ebs":{"VolumeId":"vol-fixture"}}]}]}]}' \\
    "$(date -u -d '90 minutes ago' +%FT%TZ)" "$tag"
}
[[ -z \${MOCK_AWS_FAILS:-} ]] || { echo "Unable to locate credentials" >&2; exit 255; }
case "$args" in
  *run-instances*) touch "$MOCK/up"; echo ${ID} ;;
  *get-parameter*) echo ami-fixture ;;
  *describe-security-groups*) echo sg-fixture ;;
  *describe-instance-attribute*) echo "\${MOCK_BEHAVIOUR:-terminate}" ;;
  *Ebs.DeleteOnTermination*) echo "\${MOCK_DELETE:-True}" ;;
  *terminate-instances*) touch "$MOCK/ended"; rm -f "$MOCK/up" ;;
  *describe-instances*State.Name*text) if [[ -e $MOCK/ended ]]; then echo terminated; else echo running; fi ;;
  *describe-instances*) instances ;;
  *describe-volumes*) if [[ -n \${MOCK_VOLUME_STAYS:-} ]]; then echo available; else echo "An error occurred (InvalidVolume.NotFound)" >&2; exit 254; fi ;;
esac`;
const SSH = `
echo "ssh $*" >> "$MOCK/calls"
case "$*" in
  *shutdown*) echo "\${MOCK_TIMER-Shutdown scheduled for Sat 12:00:00 UTC, use 'shutdown -c' to cancel.}" ;;
  *lab.sh\\ idle*) [[ -z \${MOCK_BUSY:-} ]] || { echo "refused: the plan x is running" >&2; exit 1; } ;;
  *fastgate-ready*) echo ready ;;
  *lab.sh\\ state*) echo "\${MOCK_STATE:-running} fixture-run" ;;
  *metrics.json*) printf '%b' "\${MOCK_SAMPLES:-}" ;;
esac`;
const LOG = 'echo "$(basename "$0") $*" >> "$MOCK/calls"';

beforeAll(async () => {
  await mkdir(join(root, "logs"), { recursive: true });
  fixture = await mkdtemp(join(root, "logs", "fg-aws-"));
  calls = join(fixture, "calls");
  await mkdir(join(fixture, "bin"));
  for (const [tool, body] of Object.entries({ aws: AWS, ssh: SSH, scp: LOG, rsync: LOG })) {
    await writeFile(join(fixture, "bin", tool), `#!/usr/bin/env bash\n${body}\n`);
    await chmod(join(fixture, "bin", tool), 0o700);
  }
});
afterAll(() => rm(fixture, { recursive: true, force: true }));
beforeEach(async () => {
  for (const file of ["up", "ended"]) await rm(join(fixture, file), { force: true });
  await writeFile(calls, "");
});

const SETTINGS = {
  BENCH_AWS_PROFILE: "fixture", BENCH_AWS_REGION: "xx-test-1", BENCH_AWS_KEY_NAME: "fixture",
  BENCH_AWS_KEY_FILE: "/nonexistent/key", BENCH_AWS_DISK_GB: "", BENCH_AWS_HOURS: "", BENCH_PRIVATE_DIR: "",
};

async function aws(args: string[], env: Record<string, string> = {}) {
  const result = Bun.spawnSync(["bash", join(root, "ctl"), "aws", ...args], {
    cwd: root,
    env: {
      PATH: `${join(fixture, "bin")}:${process.env.PATH}`, HOME: process.env.HOME, NO_COLOR: "1", MOCK: fixture,
      LOGS_DIR: join(fixture, "logs"), AWS_POLL_SECONDS: "0", ...SETTINGS, ...env,
    },
  });
  return { code: result.exitCode, out: result.stdout.toString() + result.stderr.toString(), calls: await readFile(calls, "utf8") };
}
const up = () => writeFile(join(fixture, "up"), "");

const COMMANDS: Record<string, string[]> = {
  up: ["up"], status: ["status"], "push a commit": ["push", "--commit", "HEAD"], "push a worktree": ["push", "--slot", root],
  run: ["run", "public"], stop: ["stop"], pull: ["pull"], down: ["down"], daily: ["daily", "--commit", "HEAD", "--plan", "public"],
};
for (const [name, args] of Object.entries(COMMANDS)) {
  test(`a dry run of ${name} calls neither AWS nor ssh, and needs no settings`, async () => {
    const empty = Object.fromEntries(Object.keys(SETTINGS).map((key) => [key, ""]));
    const result = await aws([...args, "--dry-run"], empty);
    expect(result.out).toContain("+ ");
    expect({ code: result.code, calls: result.calls }).toEqual({ code: 0, calls: "" });
  }, 60_000);
}

test("every command explains itself, and ctl aws refuses an unknown one", async () => {
  for (const command of ["up", "status", "push", "run", "stop", "pull", "down", "daily"]) {
    const result = await aws([command, "--help"]);
    expect(result.code).toBe(0);
    expect(result.out).toContain(`ctl aws ${command}`);
  }
  expect((await aws(["reboot"])).code).toBe(1);
});

test("up launches one tagged server, passes the three checks and leaves it running", async () => {
  const result = await aws(["up", "--hours", "5"]);
  expect(result.out).toContain(ID);
  expect(result.out).toContain("$0.464 an hour");
  expect(result.out).toMatch(/ends\s+by itself at \d{4}-/);
  expect(result.code).toBe(0);
  expect(result.calls).toContain("--instance-initiated-shutdown-behavior terminate");
  expect(result.calls).toContain("{Key=project,Value=fastgate}");
  expect(result.calls).toContain('"DeleteOnTermination":true');
  expect(result.calls).not.toContain("terminate-instances");
  const boot = await readFile(join(fixture, "logs/aws/user-data.sh"), "utf8");
  expect(boot.split("\n").slice(0, 2)).toEqual(["#!/usr/bin/env bash", "HOURS=5"]);
});

test("up refuses before any launch", async () => {
  for (const hours of ["25", "0", "x", "99"]) expect((await aws(["up", "--hours", hours])).code).toBe(1);
  expect((await aws(["up"], { BENCH_AWS_HOURS: "48" })).code).toBe(1);
  expect((await aws(["up"], { BENCH_AWS_PROFILE: "" })).out).toContain("BENCH_AWS_PROFILE is empty");
  expect((await aws(["up"], { MOCK_AWS_FAILS: "1" })).code).toBe(1);
  await up();
  const second = await aws(["up"]);
  expect(second.code).toBe(1);
  expect(second.out).toContain("is up already");
  expect(second.calls).not.toContain("run-instances");
});

const UNSAFE: Record<string, Record<string, string>> = {
  "a shutdown only stops it": { MOCK_BEHAVIOUR: "stop" },
  "its disk would stay": { MOCK_DELETE: "False" },
  "one of two disks would stay": { MOCK_DELETE: "True\tFalse" },
  "AWS gives no disk answer": { MOCK_DELETE: " " },
  "the timer is not set": { MOCK_TIMER: "No scheduled shutdown." },
};
for (const [why, env] of Object.entries(UNSAFE)) {
  test(`up ends the new server when ${why}`, async () => {
    const result = await aws(["up"], env);
    expect(result.code).toBe(1);
    expect(result.calls).toContain(`terminate-instances --instance-ids ${ID}`);
    expect(result.out).toContain(`${ID} is terminated`);
  });
}

test("status gives the id, age, time left and cost, and says when nothing runs", async () => {
  expect((await aws(["status"])).out).toContain("no server tagged project=fastgate is running");
  await up();
  const result = await aws(["status"]);
  expect(result.code).toBe(0);
  expect(result.out).toContain(ID);
  expect(result.out).toMatch(/age\s+1h 30m/);
  expect(result.out).toMatch(/time left\s+3h (29|30)m/);
  expect(result.out).toContain("$0.70");
  expect(result.out).toContain("running fixture-run");
  expect((await aws(["status"], { MOCK_AWS_FAILS: "1" })).code).toBe(1);
});

test("run refuses a busy server and starts a plan on an idle one", async () => {
  await up();
  const busy = await aws(["run", "public"], { MOCK_BUSY: "1" });
  expect(busy.code).toBe(1);
  expect(busy.calls).not.toContain("scp");
  const idle = await aws(["run", "public"]);
  expect(idle.code).toBe(0);
  expect(idle.calls).toMatch(/lab\.sh start \d{8}T\d{6}Z-public/);
});

test("pull fails when a sample did not arrive", async () => {
  await up();
  const result = await aws(["pull"], { MOCK_SAMPLES: "./r/results/a/metrics.json\\n" });
  expect(result.code).toBe(1);
  expect(result.out).toContain("1 of 1 samples did not arrive");
});

test("down ends the tagged server and proves that its disk is gone", async () => {
  await up();
  const result = await aws(["down"]);
  expect(result.code).toBe(0);
  expect(result.calls).toContain(`terminate-instances --instance-ids ${ID}`);
  expect(result.out).toContain("vol-fixture is gone");
});

test("down refuses a server without the tag, even by its id and with --force", async () => {
  await up();
  for (const args of [["down"], ["down", ID], ["down", ID, "--force"]]) {
    const result = await aws(args, { MOCK_TAG: "another" });
    expect(result.code).toBe(1);
    expect(result.out).toContain("does not carry the tag project=fastgate");
    expect(result.calls).not.toContain("terminate-instances");
  }
});

test("every query for servers filters on the tag", async () => {
  await up();
  const { calls } = await aws(["down"]);
  const queries = calls.split("\n").filter((line) => line.includes("describe-instances") && !line.includes("--instance-ids"));
  expect(queries.length).toBeGreaterThan(0);
  for (const query of queries) expect(query).toContain("Name=tag:project,Values=fastgate");
});

test("down keeps a server that is busy or whose results did not arrive, unless forced", async () => {
  await up();
  for (const env of [{ MOCK_BUSY: "1" }, { MOCK_SAMPLES: "./r/metrics.json\\n" }]) {
    const kept = await aws(["down"], env);
    expect(kept.code).toBe(1);
    expect(kept.calls).not.toContain("terminate-instances");
  }
  expect((await aws(["down", "--force"], { MOCK_BUSY: "1" })).code).toBe(0);
});

test("down exits 1 when the disk is still there", async () => {
  await up();
  const result = await aws(["down"], { MOCK_VOLUME_STAYS: "1" });
  expect(result.code).toBe(1);
  expect(result.out).toContain("vol-fixture is not confirmed gone");
});

test("push sends a worktree's files without env files or ignored ones, and builds on the server", async () => {
  await up();
  const result = await aws(["push", "--slot", root]);
  expect(result.out).toMatch(/pushed \S+/);
  expect(result.code).toBe(0);
  expect(result.calls).toMatch(/scp .*fastgate\.tar\.zst .*bench\.tar\.zst/);
  expect(result.calls).toContain("lab.sh push");
  await writeFile(calls, "");
  const refused = await aws(["push", "--slot", root], { MOCK_BUSY: "1" });
  expect(refused.code).toBe(1);
  expect(refused.calls).not.toContain("fastgate.tar.zst");
}, 60_000);

test("daily ends its own server, whether the plan finished or stopped", async () => {
  for (const [state, code] of [["done", 0], ["stopped", 1]] as const) {
    await rm(join(fixture, "ended"), { force: true });
    await writeFile(calls, "");
    const result = await aws(["daily", "--commit", "HEAD", "--plan", "public"], { MOCK_STATE: state });
    expect(result.calls).toContain("lab.sh start");
    expect(result.calls).toContain(`terminate-instances --instance-ids ${ID}`);
    expect(result.code).toBe(code);
  }
}, 60_000);

test("daily leaves a server it did not start alone", async () => {
  await up();
  const result = await aws(["daily", "--commit", "HEAD", "--plan", "public"]);
  expect(result.code).toBe(1);
  expect(result.calls).not.toContain("terminate-instances");
});
