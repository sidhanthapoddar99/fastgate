import { createHash } from "node:crypto";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fixtureEnv, fixtureGit } from "./fixture-env";

export const root = resolve(import.meta.dir, "../../..");
const commit = "a".repeat(40);
const OLD_PIN_NAME = "fast-gate";
export const key = `0.1.63-${commit}`;
export const idle = JSON.stringify({ ok: true, queue: { running: [], waiting: [], damaged: [] } });

export type Fixture = Awaited<ReturnType<typeof createFixture>>;

async function privateCheckout(home: string) {
  const checkout = join(home, "default-checkout");
  await mkdir(checkout);
  // The native gate holds the source checkout's gate lock for the whole test rung.
  fixtureGit(checkout, "init", "--quiet", "--initial-branch=main");
  await Promise.all([
    ...["ctl", "fastgate.toml", "scripts"].map(name => symlink(join(root, name), join(checkout, name))),
    ...["apps/fastgate", "tools/parity"].map(path => mkdir(join(checkout, path), { recursive: true })),
  ]);
  return checkout;
}

async function createFixture(pinName: string) {
  const home = await mkdtemp(join(tmpdir(), "fg-gate-rollout-"));
  const checkout = await privateCheckout(home);
  const tools = join(home, "bin");
  const state = join(home, ".local", "state", "fast-gate-dev");
  const pin = join(state, "pins", key);
  const fullLock = join(home, ".cache", "fast-gate-agent", "full-suite.lock");
  const gateLock = join(home, "ctl-gate.lock");
  await mkdir(tools);
  await mkdir(pin, { recursive: true, mode: 0o700 });
  await mkdir(join(state, "pending"), { mode: 0o700 });
  await mkdir(join(state, "receipts"), { mode: 0o700 });
  await mkdir(resolve(fullLock, ".."), { recursive: true });
  await writeFile(join(state, "mode.lock"), "", { mode: 0o600 });

  async function script(tool: string, body: string) {
    const contents = "#!/bin/bash\nset -eu\n" + body + "\n";
    await writeFile(tool, contents, { mode: 0o500 });
    return contents;
  }

  await script(join(tools, "getent"), `
    if [[ $1 == passwd && $2 == "$EUID" ]]; then
      printf 'fixture:x:%s:%s::%s:/bin/bash\\n' "$EUID" "$(id -g)" "$FG_FIXTURE"
    else
      exec /usr/bin/getent "$@"
    fi
  `);
  await script(join(tools, "cargo"), `
    touch "$FG_FIXTURE/cargo-ran"
    if [[ $FG_PIN_SCENARIO == hold-legacy ]]; then
      until [[ -e $FG_FIXTURE/release ]]; do sleep .05; done
    fi
  `);
  await script(join(tools, "systemctl"), '[[ $* == "--user list-units "* ]]; cat "$FG_FIXTURE/units"');
  // Exercise the wrapper and its inherited locks inside the test rung's lid.
  await script(join(tools, "systemd-run"), 'while [[ $1 != -- ]]; do shift; done; shift; exec "$@"');
  await script(join(tools, "flock"), `
    if [[ $FG_PIN_SCENARIO == drain-timeout && $1 == -w ]]; then
      [[ $2 == 600 && $3 == -x ]]
      exec /usr/bin/flock -w 0.05 -x "$4"
    fi
    exec /usr/bin/flock "$@"
  `);
  await writeFile(join(home, "units"), "");
  await writeFile(join(home, "queue.json"), idle);
  const binary = join(pin, "binary");
  const contents = await script(binary, `
    if [[ $1 == --version ]]; then
      if [[ $FG_PIN_SCENARIO == hold-profile ]]; then
        : > "$FG_FIXTURE/profile-ready"
        until [[ -e $FG_FIXTURE/profile-release ]]; do sleep .05; done
      fi
      echo "${pinName} 0.1.63"
      exit
    fi
    if [[ $1 == gate && $FG_PIN_SCENARIO == worker-test* ]]; then
      if [[ $2 == --help ]]; then
        echo --max-threads --max-memory --test-all --test-target --require-test-target --no-cache
      elif [[ $# == 4 && $4 == --help ]]; then
        [[ $2 == --test-presubmit && $FG_PIN_SCENARIO != worker-test-old-pin ]]
      else
        printf '%s\\n' "$@" > "$FG_FIXTURE/native-args"
        [[ $FG_PIN_SCENARIO != worker-test-refused ]] || exit 3
      fi
      exit
    fi
    if [[ $1 == land && $FG_PIN_SCENARIO == merge-* ]]; then
      [[ $FG_PIN_SCENARIO != merge-incapable ]] || exit 2
      if [[ $2 == --help ]]; then
        [[ $FG_PIN_SCENARIO != merge-probe-failed ]] || exit 70
        exit 0
      fi
      flock -nx "$FG_FIXTURE/.local/state/fast-gate-dev/mode.lock" true || exit 42
      printf '%s\\n' "$@" > "$FG_FIXTURE/land-args"
      exit 3
    fi
    [[ $1 == queue ]]
    if [[ $2 == --json ]]; then cat "$FG_FIXTURE/queue.json"; exit; fi
    if [[ $2 == exec && $# == 3 && $3 == --help ]]; then
      case "$FG_PIN_SCENARIO" in
        refuse-estimate|resource-retry-*) printf '      --estimate <KEY>\n      --estimate-mode <MODE>\n' ;;
        refuse-old-estimate) printf '      --estimate <KEY>\n' ;;
        *) exit 2 ;;
      esac
      exit
    fi
    [[ $2 == exec && $4 == --run ]]
    printf '%s\\n' "$@" > "$FG_FIXTURE/pin-args"
    case "$FG_PIN_SCENARIO" in
      refuse|refuse-estimate|refuse-old-estimate)
        echo '{"exit_code":2,"diagnostics":[{"rendered":"the ask cannot fit"}]}'
        exit 2 ;;
      resource-retry-*)
        run=$5
        output_dir="$FASTGATE_HOME/queue/v1/output"
        output="$output_dir/$run+fixture.log"
        session="$FG_FIXTURE/.local/state/fast-gate-dev/pending/$run"
        mkdir -p -- "$output_dir" "$session/gate-receipts"
        touch "$session/payload-start"
        mode=unknown estimate=none
        for option; do
          case "$option" in
            --estimate-mode=*) mode=\${option#*=} ;;
            --estimate=*) estimate=$option ;;
            --) break ;;
          esac
        done
        printf '%s %s %s\n' "$run" "$mode" "$estimate" >> "$FG_FIXTURE/attempts"
        if [[ $mode == ceiling || $mode == rebuild-ceiling ]]; then
          [[ ! -e "$session/gate-receipts/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.all.all" ]]
          if [[ $FG_PIN_SCENARIO != resource-retry-twice ]]; then
            printf 'successful attempt output\n' > "$output"
            printf 'committed second pass\n' > "$session/gate-receipts/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.all.all"
            jq -n --arg run "$run" --arg output "$output" \
              '{exit_code:0,exec:{run:$run,ended:"exited",exit_code:0,output:$output}}'
            exit
          fi
        fi
        printf 'failed attempt output\n' > "$output"
        printf 'discarded first pass\n' > "$session/gate-receipts/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.all.all"
        memory=134217728
        [[ $FG_PIN_SCENARIO != resource-retry-invalid ]] || memory=536870912
        jq -n --arg run "$run" --arg output "$output" --argjson memory "$memory" \
          '{schema_version:1,command:"queue exec",ok:false,exit_code:3,
            exec:{run:$run,ended:"retired",exit_code:null,signal:null,output:$output,memory:$memory,
            requested:{memory:536870912},retry_memory:536870912}}'
        [[ $FG_PIN_SCENARIO != resource-retry-interrupt ]] || kill -INT "$PPID"
        exit 3 ;;
      crash) exit 70 ;;
      not-run)
        printf '{"exit_code":130,"exec":{"run":"%s","ended":"not-run","exit_code":null}}\\n' "$5"
        exit 130 ;;
      false-pass)
        printf '{"exit_code":0,"exec":{"run":"%s","ended":"exited","exit_code":0}}\\n' "$5"
        exit 0 ;;
      live-output|hold-profile)
        output_dir="$FASTGATE_HOME/queue/v1/output"
        output="$output_dir/$5+fixture.log"
        mkdir -p -- "$output_dir"
        touch "$FG_FIXTURE/.local/state/fast-gate-dev/pending/$5/payload-start"
        printf 'first output\\n' > "$output"
        until [[ -e $FG_FIXTURE/release ]]; do sleep .05; done
        printf 'last output\\n' >> "$output"
        jq -n --arg run "$5" --arg output "$output" \
          '{exit_code:0,exec:{run:$run,ended:"exited",exit_code:0,output:$output}}' ;;
      gate-retired|gate-green|gate-red)
        run=$5
        output_dir="$FASTGATE_HOME/queue/v1/output"
        mkdir -p -- "$output_dir"
        output="$output_dir/$run+fixture.log"
        while [[ $1 != -- ]]; do shift; done; shift
        rc=0
        "$@" > "$output" 2>&1 || rc=$?
        if [[ $FG_PIN_SCENARIO == gate-retired ]]; then
          jq -n --arg run "$run" --arg output "$output" \
            --arg cause 'cap: check \`fastgate queue exec --memory\`' \
            '{exit_code:3,diagnostics:[{rendered:$cause}],exec:{run:$run,ended:"retired",exit_code:null,output:$output}}'
          exit 3
        fi
        jq -n --arg run "$run" --arg output "$output" --argjson rc "$rc" \
          '{exit_code:$rc,exec:{run:$run,ended:"exited",exit_code:$rc,output:$output}}'
        exit "$rc" ;;
      wait)
        trap 'exit 130' INT
        printf '%s\\n' "$5" > "$FG_FIXTURE/waiting"
        while :; do sleep 1; done ;;
      *) exit 99 ;;
    esac
  `);
  const digest = createHash("sha256").update(contents).digest("hex");
  await writeFile(join(pin, "source"), `0.1.63 ${commit} ${digest}\n`, { mode: 0o600 });
  return { home, checkout, ctl: join(checkout, "ctl"), tools, state, gateLock, fullLock, binary };
}

export function spawn(fixture: Fixture, args: string[], scenario = "", cwd = fixture.checkout) {
  return Bun.spawn(args, {
    cwd,
    env: {
      ...fixtureEnv(),
      CTL_ROOT: cwd,
      PATH: `${fixture.tools}:${process.env.PATH}`,
      FG_FIXTURE: fixture.home,
      FG_PIN_SCENARIO: scenario,
      FASTGATE_HOME: join(fixture.home, "fastgate"),
      WORKTREE_ONLY: "0",
      GATE_LOCK_FILE: fixture.gateLock,
      TEST_MEMORY: "256M",
      CARGO_BUILD_JOBS: "1",
      RUST_TEST_THREADS: "",
    },
    stdout: "pipe",
    stderr: "pipe",
  });
}

export async function outcome(child: ReturnType<typeof spawn>) {
  const [out, err, code] = await Promise.all([
    new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited,
  ]);
  return { out, err, code };
}

export function tryTrial(fixture: Fixture, scenario: string, command: string[] = []) {
  return spawn(fixture, [...command, fixture.ctl, "gate-queue", "trial", key, "1", "256", "--", "false"], scenario);
}

export async function withFixture(run: (fixture: Fixture) => Promise<void>, pinName = OLD_PIN_NAME) {
  const fixture = await createFixture(pinName);
  try {
    await run(fixture);
  } finally {
    await rm(fixture.home, { recursive: true, force: true });
  }
}
