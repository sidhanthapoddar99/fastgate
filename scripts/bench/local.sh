#!/usr/bin/env bash
# Run one plan on this machine. A workstation's numbers are a diagnostic: other work shares the machine,
# so they show script faults and large differences, and are never published.
#
# Usage: bash scripts/bench/local.sh <plan> --fastgate <binary> [--cpus 0-7] [--lab <folder>] [--one]
#   --cpus   the cores the whole run may use; give it the count the plan's server has
#   --lab    holds the checkouts, homes and results (default: /var/tmp/fastgate-lab)
#   --one    one sample per cell, to try the scripts; it still builds and tests
# junit5 and abseil-cpp run on the server only: their configs name a script at its path there.
set -euo pipefail
BENCH_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
source "$BENCH_DIR/../common/_lib.sh"
load_env_files
source "$BENCH_DIR/_projects.sh"

plan='' binary='' cpus=0-7 lab=/var/tmp/fastgate-lab one=()
while (( $# )); do
  case $1 in
    -h|--help) sed -n '2,9s/^# \{0,1\}//p' "${BASH_SOURCE[0]}"; exit 0 ;;
    --fastgate) binary=${2:-}; shift 2 ;;
    --cpus) cpus=${2:-}; shift 2 ;;
    --lab) lab=${2:-}; shift 2 ;;
    --one) one=(--dry-run); shift ;;
    -*) die "unknown argument $1" ;;
    *) [[ -z $plan ]] || die "one plan at a time"; plan=$1; shift ;;
  esac
done
[[ -n $plan && -x $binary ]] || die "a plan and --fastgate <binary> are required"
plan=$(plan_file "$plan")
run=$lab/runs/$(date -u +%Y%m%dT%H%M%SZ)-$(basename "$plan" .json)
mkdir -p "$lab/bin" "$lab/src" "$run"
install -m755 "$binary" "$lab/bin/fastgate"
cp "$plan" "$run/plan.json"
sources=$(private_sources)
while IFS=$'\t' read -r repo commit checkout; do
  [[ -n $repo ]] && grep -q "\"$repo\"" "$plan" || continue
  [[ -e $lab/src/$repo ]] || bash "$BENCH_DIR/clone-source.sh" "$checkout" "$commit" "$lab/src/$repo"
done <<< "$sources"

# FG_NO_FETCH: the registry here is full already, and an adapter's `cargo fetch` would be bare Cargo.
export FG_LAB=$lab FG_RESULTS=$run/results FG_NO_FETCH=1 FG_INSTANCE="$(uname -n), cores $cpus (DIAGNOSTIC)"
export PATH="$lab/bin:$PATH" PYTHONDONTWRITEBYTECODE=1
cd "$lab"
rc=0
taskset -c "$cpus" python3 "$BENCH_DIR/runner.py" "$run/plan.json" "${one[@]}" 2>&1 | tee "$run/runner.log" || rc=$?
python3 -I "$BENCH_DIR/summarise.py" --results "$run/results" --plan "$run/plan.json" || (( rc )) || rc=1
say "results: $run"
exit "$rc"
