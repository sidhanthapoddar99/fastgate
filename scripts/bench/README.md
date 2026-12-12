# The benchmark scripts

`runner.py` runs a plan's cells in order and knows nothing about any one project. Each project has one Bash adapter, which says how to set the project up, how to make each tool cold, which files to edit and how to run each tool. `ctl aws` runs all of this on one AWS server; `local.sh` runs a plan here, for a diagnostic.

## Where things are

| Path | What it holds |
|---|---|
| `runner.py`, `measure.py`, `sampler.py` | run the cells, measure one command, sample the machine |
| `preflight.py`, `check-sample.py`, `summarise.py`, `shadow-summary.py` | refuse a bad setup, check a sample, sum up a run |
| `lab.sh` | the half of `ctl aws` that runs on the server |
| `projects/repos/<repo>.sh`, `projects/configs/` | one adapter per public project, and the configs they use |
| `plans/` | JSON plans; `runner.py` documents the format |

Projects that are not public stay out of this repo. `BENCH_PRIVATE_DIR` in `.env` names a folder with `repos/`, `configs/` and `plans/` in the same layout, plus `sources.txt`, which names the git checkout of each of them.

## Layout on the server

```text
~/fastgate-lab/
  bench/scripts/            this folder
  bench/private/            the files from BENCH_PRIVATE_DIR
  bench/runs/<run id>/      the plan, the build's identity, runner.log and results/<repo>/<scenario>/<tool>/<NN>/
  src/<repo>/               the pristine checkout, at the pinned commit
  tools/<repo>/<tool>/      one checkout per tool (a git worktree of src/<repo>), so no tool reuses another's build
  wt/<repo>/<tool>/<name>/  fresh worktrees made by the worktree scenarios
  home/<repo>/<tool>/       per-tool caches: FASTGATE_HOME, CCACHE_DIR, SCCACHE_DIR, GOCACHE, GRADLE_USER_HOME
```

Downloaded dependencies (the Cargo registry, the pnpm store, Go modules, Maven artifacts, the uv cache) are shared, because no tool is judged on download speed.

## The functions

```bash
# repos/ruff.sh — the example; every adapter defines all of these.

REPO=ruff
URL=https://github.com/astral-sh/ruff.git
COMMIT=b117d96a984357f7e7560e8672c4a382e203f5da
TOOLS=(nextest fastgate cargo-test sccache)   # the own command first, then fastgate (and fastgate-nocache), then peers
LEAF=crates/ruff_wasm/src/lib.rs              # a file nothing else depends on
SHARED=crates/ruff_text_size/src/lib.rs       # a file many packages depend on
COMMENT='//'                                  # the line-comment marker for both files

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
    fastgate)   fastgate run --json --no-fail-fast --config "$CONFIGS/ruff.fastgate.toml" --cache ;;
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
| `before_warm <tool> <checkout>` | before a warm scenario's untimed warm-up run | nothing |
| `want_full_run` | before a warm-up, so a change-selected tool runs everything once | nothing |
| `worktree_cleanup <worktree>` | after each fresh-worktree and four-worktree sample | `git worktree remove --force` |

## fastgate's own tools

Every adapter runs two fastgate tools from one config, each with its own checkout and home. `fastgate` reuses a verified pass. `fastgate-nocache` runs the same selection fresh. `projects/repos/_common.sh` gives the helpers: `is_fastgate`, `fastgate_run` and `install_config`.

A name after `fastgate-` picks a variant, each with its own config, checkout and home:

| Name | What it does |
|---|---|
| `fastgate-<label>` | any other config, with `--cache` |
| `fastgate-…-nocache` | every target fresh |
| `fastgate-…-shadow` | `--cache-shadow`: every target runs, and the report says what would have been reused. `shadow-summary.py` sums it up |
| `fastgate-arm-<x>` | a profile arm: the same target config as the other arms, and its own `[rust.test-profile]` from `configs/homes/<tool>.toml`. `preflight.py` refuses arms that differ in anything else |

The runner sets `CELL` to the scenario as a plain shell variable, and `fastgate_run` reads it to pass `--no-cache` in the cold cell. An adapter that starts a new Bash must hand `CELL` on.

## Rules

- `run_tool` runs the exact command a developer of that repo would run, with 8 workers where the tool takes a count.
- `make_cold` never deletes downloaded dependencies or the toolchain, and never deletes `src/`.
- An edit appends one comment line to `LEAF` or `SHARED`; the runner restores the original bytes after the sample and checks `git status` is clean.
- fastgate always runs with `--json`; the runner keeps `stdout.log` as its report.
- A peer that cannot run in a scenario (for example `pytest-testmon` on a cold tree, which is just a full run) still runs; the result says what it did.
