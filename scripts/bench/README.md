# The benchmark scripts

`runner.py` runs a plan's cells in order and knows nothing about any one project. Each project has one Bash adapter, which says how to set the project up, how to make each tool cold, which files to edit and how to run each tool. It runs on an AWS server, or on several at once: the lead starts them with the AWS CLI for now, and anyrig will later. `server-setup.sh` is the server's user data, and `lab.sh` pushes, starts and stops a plan there. `local.sh` runs a plan here, for a diagnostic.

## Where things are

| Path | What it holds |
|---|---|
| `runner.py`, `jobs.py` | the order of a plan's cells; one set-up, warm-up or sample, with its time limit |
| `measure.py`, `sampler.py`, `sweep.py` | measure one command, sample the machine, find and end everything a sample started |
| `adapter.py`, `checkouts.py`, `broken.py` | ask a project's adapter and prove its config; make the checkouts and worktrees; edit a checkout, and judge a broken edit |
| `forms.py` | which form of config the measured fastgate reads, and the files of that form |
| `preflight.py`, `check-sample.py`, `summarise.py`, `shadow-summary.py` | refuse a bad setup, check a sample, sum up a run |
| `samples.py`, `counts.py`, `compare.py` | read a sample's reports, read the case counts an own command prints, compare fastgate with the own command |
| `db-parity.py`, `db_sides.py`, `db_project.py`, `db_runs.py` | the ways to get a private PostgreSQL database, on a made-up project: isolation, copies killed at random moments, and the time of each copy. Below 0.9.0 they are the `[database]` broker and the resource recipe, from 0.9.0 on the skill's `pg.sh` as a service. Two `--fastgate` set an older and a new one beside each other. It runs by itself, not in a plan |
| `tests/` | the harness against a toy project and a fake fastgate: `python3 -I scripts/bench/tests/test_harness.py` and `test_reading.py` |
| `server-setup.sh` | the server's boot script, sent as its user data: the packages and tools, and a shutdown timer after `HOURS` hours (24 without one) |
| `lab.sh` | the commands on the server: `idle`, `has`, `push`, `start`, `script`, `stop` and `state` |
| `projects/repos/<repo>.sh`, `projects/configs/` | one adapter per public project, and the configs they use |
| `plans/` | JSON plans; `runner.py` documents the format |

Projects that are not public stay out of this repo. `BENCH_PRIVATE_DIR` in `.env` names a folder with `repos/`, `configs/` and `plans/` in the same layout, plus `sources.txt`, which names the git checkout of each of them.

## Layout on the server

```text
~/fastgate-lab/
  bench/scripts/            this folder
  bench/private/            the files from BENCH_PRIVATE_DIR
  bench/runs/script-<job>/  a private script's log and its work folder, with its checkouts and its results
  bench/runs/<run id>/      the plan, the build's identity, runner.log and results/<repo>/<scenario>/<tool>/<NN>/
  src/<repo>/               the pristine checkout, at the pinned commit
  tools/<repo>/<tool>/      one checkout per tool (a git worktree of src/<repo>), so no tool reuses another's build
  wt/<repo>/<tool>/<name>/  fresh worktrees made by the worktree scenarios
  home/<repo>/<tool>/       per-tool caches: FASTGATE_HOME, CCACHE_DIR, SCCACHE_DIR, GOCACHE, GRADLE_USER_HOME
```

Downloaded dependencies (the Cargo registry, the pnpm store, Go modules, Maven artifacts, the uv cache) are shared, because no tool is judged on download speed.

## The plans

| Plan | What it is for |
|---|---|
| `v020-canary.json` | one sample per cell on every project, and every broken edit. It must be good before the long plan starts |
| `v020.json` | the own command against fastgate, one project per language |
| `public.json` | the older series: the long configs alone |

`runner.py <plan> --check` proves in a second that every adapter, tool, config and scenario of a plan exists. `lab.sh start` runs it first.

A sample has a time limit, from the plan's `limit_s` or `LIMITS` in `jobs.py`. At the limit, or after five minutes with next to no CPU use, it ends with everything it started and counts as a failure with its output. A plan started with `lab.sh start` is ended by `lab.sh stop`, and a bare `systemctl --user stop fastgate-bench` ends the same processes.

## The result

`summarise.py` writes one table per language first: the own command against fastgate in each cell, the ratio, and `SLOWER` when fastgate's median is above the slowest sample of the own command. It lists wrong passes before anything else. The case counts of both must be equal, so a project whose own count could not be read fails the run. `--own-from <summary.json>` takes own samples from an earlier run on the same kind of machine.

## The functions

Beside these, an adapter sets `LANGUAGE`, `CODE_EDIT` and `BREAKS`; `broken.py` documents the breaks. `LEAF_CODE_EDIT` and `SHARED_CODE_EDIT` replace `CODE_EDIT` for one file. `MORE_TOOLS` names tools that a plan may use and that the adapter does not run by default.

```bash
# repos/ruff.sh — the example; every adapter defines all of these.

REPO=ruff
URL=https://github.com/astral-sh/ruff.git
COMMIT=b117d96a984357f7e7560e8672c4a382e203f5da
LANGUAGE=Rust                                 # its table in the result
TOOLS=(nextest fastgate cargo-test sccache)   # the own command first, then fastgate (and fastgate-nocache), then peers
LEAF=crates/ruff_wasm/src/lib.rs              # a file nothing else depends on
SHARED=crates/ruff_text_size/src/lib.rs       # a file many packages depend on
COMMENT='//'                                  # the line-comment marker for both files
CODE_EDIT='pub const FASTGATE_BENCH: &str = "{note}";'   # a line that changes what is built

repo_setup() {          # $1 = checkout. Once per checkout, untimed: toolchains, installs, prebuilds.
  cd "$1" && mise trust -q && mise install -q && cargo fetch --locked
}

tool_env() {            # $1 = tool, $2 = its cache home. Exported before every run of that tool.
  export INSTA_UPDATE=no MDTEST_UPDATE_SNAPSHOTS=0 CARGO_BUILD_JOBS=8
  [[ $1 == sccache ]] && export RUSTC_WRAPPER=sccache SCCACHE_DIR="$2/sccache"
  return 0
}

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home. Remove build output and tool caches.
  rm -rf "$2/target" "$3"/*      # keeps downloads, drops every build
}

run_tool() {            # $1 = tool, $2 = checkout. Runs in the checkout; its exit code is the result.
  case $1 in
    nextest)    cargo nextest run --workspace --locked --build-jobs 8 --test-threads 8 ;;
    cargo-test) cargo test --workspace --locked -j 8 ;;
    sccache)    cargo nextest run --workspace --locked --build-jobs 8 --test-threads 8 ;;
    fastgate*)  fastgate_run "$1" ;;
    *)          no_tool "$1" ;;      # without this line an unknown tool passes in no time
  esac
}

worktree_setup() {      # $1 = a new worktree. Untimed: whatever a fresh checkout needs before its first run.
  :
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home. Folders the run fills, one per line.
  printf '%s\n' "$2/target" "$3"
}
```

## Optional functions

An adapter may also define these; the runner calls each one only when it exists.

| Function | Called | Default when absent |
|---|---|---|
| `tool_checkout <tool> <src> <dest>` | once per tool, to make its checkout | `git worktree add --detach` |
| `worktree_create <tool-checkout> <dest>` | for each fresh worktree | `git worktree add --detach … HEAD` |
| `after_sample <tool> <checkout>` | after every timed sample and every warm-up | nothing |
| `want_full_run` | before a warm-up, so a change-selected tool runs everything once | nothing |
| `truth_env` | before the fresh run that a broken edit is judged by, to turn off a cache that the language's own tool keeps | nothing |
| `worktree_cleanup <worktree>` | after each sample of a cell with worktrees | `git worktree remove --force` |

## The two forms of a config

A fastgate below 0.9.0 reads `fastgate.toml` with `.fastgate/boundaries/*.toml` and `.fastgate/reads.toml`. From 0.9.0 on it reads `.fastgate/fastgate.yaml` with the files in the folders beside it. Both lie in the same `configs/<name>/`, and the version of the fastgate on PATH picks one, so the same files measure an older fastgate and a new one. Each version gets a lab of its own on the server.

- `config_form` and `config_files` in `_common.sh` decide it, for the adapters and for the Python scripts.
- `.fastignore` holds for both forms. When the new form needs other lines, they lie in `.fastignore-0.9`, which is installed as `.fastignore`. The new form names the docs that count there, with `!`; the old one names them in a boundary.
- A plan whose config lacks the form of the measured fastgate stops at `--check`. The `-long` configs, an older series, exist in the old form alone.
- `metrics.json` keeps the form as `config_form`.

## fastgate's own tools

Every adapter runs two fastgate tools from one config, each with its own checkout and home. `fastgate` reuses a verified pass. `fastgate-nocache` runs the same selection fresh. `projects/repos/_common.sh` gives the helpers: `is_fastgate`, `fastgate_run`, `install_config`, `config_name`, `no_tool`, and `phase build|test <command>`, which times the two halves of an own command.

A name after `fastgate-` picks a variant, each with its own config, checkout and home:

| Name | What it does |
|---|---|
| `fastgate-<label>` | any other config, with reuse on |
| `fastgate-long` | the hand-made config `<repo>-long/`, with the reporter files it needs |
| `fastgate-…-nocache` | every target fresh |
| `fastgate-…-shadow` | `--cache-shadow`: every target runs, and the report says what would have been reused. `shadow-summary.py` sums it up |
| `fastgate-arm-<x>` | a profile arm: the same target config as the other arms, and its own `[rust.test-profile]` from `configs/homes/<tool>.toml`. `preflight.py` refuses arms that differ in anything else. Only below 0.9.0: a newer home holds no build profile, so two profiles are two configs, each with its own `languages/rust.yaml` |

The runner sets `CELL` to the scenario as a plain shell variable, and `fastgate_run` reads it to pass `--no-cache` in the cold cell. A block with `"as_user": true` runs the cold cell with `--cache` in its empty home, so fastgate pays for saving its passes as it does for a user, and its edits change code and not comments. An adapter that starts a new Bash must hand `CELL` and `CONFIG_FORM` on.

## Rules

- `run_tool` runs the exact command a developer of that repo would run, with 8 workers where the tool takes a count.
- `make_cold` never deletes downloaded dependencies or the toolchain, and never deletes `src/`.
- An edit appends one line to `LEAF` or `SHARED`: a comment, or with `"as_user": true` the adapter's `CODE_EDIT`, because a comment leaves a Go or C test program as it was and so measures nothing; the runner restores the original bytes after the sample and checks `git status` is clean.
- fastgate always runs with `--json`; the runner keeps `stdout.log` as its report.
- A peer that cannot run in a scenario (for example `pytest-testmon` on a cold tree, which is just a full run) still runs; the result says what it did.
