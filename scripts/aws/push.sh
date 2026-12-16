#!/usr/bin/env bash
# aws/push.sh — `ctl aws push`: send fastgate's source, the bench scripts and the private projects to the
# server, and build fastgate there, because a binary built here may need a newer glibc than the server has.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"
source "$CTL_ROOT/scripts/worktree/_git.sh"

usage() { print_help "aws push" "send and build the fastgate to measure" 'aws push --commit REF | --slot NAME [--name NAME] [--program DIR] [--sources LIST] [--dry-run] [-h]' \
"What to measure, one of
  --commit REF  a commit of this repo
  --slot NAME   a worktree's files as they are now: a name under .worktrees/, or a path. Files Git
                ignores, env files, target/ and .worktrees/ stay here

Options
$NAME_HELP
  --program DIR install the fastgate in this folder instead of building one: its fastgate and build.txt,
                as another server built them from the same commit
  --sources LIST  only these projects of sources.txt, with commas between them, or none  (default: all)
  --dry-run     print every command and run none
  -h, --help    show this help

It also sends scripts/bench from the same commit or worktree, with the reporters its links name taken from
there too, so the plans and configs match the fastgate they measure; from BENCH_PRIVATE_DIR the private
adapters, configs and plans; and the pinned source of each project in its sources.txt. The server's
helper lab.sh and the source cloner come from this checkout, because they speak this command's protocol.
It refuses while a plan or a build runs on the server." \
"Next: ctl aws run <plan>."; }

commit='' slot='' name='' program='' wanted=all
while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --commit) commit="${2:-}"; shift 2 || die "--commit needs a commit" ;;
    --slot) slot="${2:-}"; shift 2 || die "--slot needs a worktree" ;;
    --program) program="${2:-}"; shift 2 || die "--program needs a folder" ;;
    --sources) wanted="${2:-}"; shift 2 || die "--sources needs a list" ;;
    --name) name="${2:-}"; shift 2 || die "--name needs a server" ;;
    --dry-run) DRY=1; shift ;;
    *) die "unknown argument $1; run ctl aws push -h" ;;
  esac
done
if [[ -n $commit ]]; then [[ -z $slot ]] || die "--commit or --slot, not both"
else [[ -n $slot ]] || die "what to measure: --commit REF or --slot NAME"; fi
[[ -z $program || -n $commit ]] || die "--program goes with --commit, because a worktree's files have no name to compare"

# slot_files <folder> <list> — the worktree's tracked files and the new ones Git does not ignore.
slot_files() {
  local file
  git -C "$1" ls-files -z --cached --others --exclude-standard \
    | { grep -zvE '(^|/)(\.env(\.[^/]*)?|target|\.worktrees)(/|$)' || true; } \
    | while IFS= read -r -d '' file; do
        if [[ -e $1/$file || -L $1/$file ]]; then printf '%s\0' "$file"; fi   # Git still lists a deleted file
      done > "$2"
  [[ -s $2 ]] || die "no files in $1"
}

aws_setup
find_server "$name"
if [[ -n $commit ]]; then
  sha=$(git rev-parse --verify --quiet "$commit^{commit}") || die "no commit $commit"
  label=$(commit_label "$sha") || exit 1
  if [[ -n $program ]] && (( ! DRY )); then
    [[ -f $program/fastgate && $(head -n 1 "$program/build.txt" 2>/dev/null) == "$label" ]] || die "$program does not hold fastgate $label"
  fi
else
  [[ -d $slot ]] || slot="$(wt_main_tree "$CTL_ROOT")/.worktrees/$slot"
  slot=$(cd "$slot" 2>/dev/null && pwd -P) || die "no such worktree"
  [[ $(git -C "$slot" rev-parse --show-toplevel) == "$slot" ]] || die "$slot is not the top of a worktree"
  sha=$(git -C "$slot" rev-parse HEAD)
  # A working tree has no name of its own, so the time tells two pushes of one slot apart.
  label="$(basename "$slot" | tr -c 'A-Za-z0-9.\n-' _)-${sha:0:8}-$(date -u +%H%M%S)"
fi

step "waiting for the server's setup"
ready=''
for _ in {1..160}; do
  ready=$(value ready "${SSH[@]}" 'if [ -e /var/lib/fastgate-ready ]; then echo ready; elif [ -e /var/lib/fastgate-setup-failed ]; then echo failed; fi' 2>/dev/null) || true
  [[ $ready != ready && $ready != failed ]] || break
  sleep "$POLL"
done
[[ $ready == ready ]] || die "the server's setup did not finish (${ready:-no answer}); its log is /var/log/fastgate-setup.log there"
try "${SSH[@]}" "mkdir -p inputs && rm -f inputs/source-*.tar.zst inputs/fastgate inputs/build.txt && echo 'EC2 $INSTANCE_TYPE' > inputs/instance"
send "$BENCH_DIR/lab.sh"
lab idle

step "packing $label"
work="$SERVER_DIR/push"
try rm -rf "$work"
mkdir -p "$work"
pack="zstd -q -T0 -f -o"
# The bench scripts come from what is measured, so a commit never runs with another ref's plans or configs.
if [[ -n $commit ]]; then
  sh_try "git archive --prefix=fastgate/ $sha | $pack '$work/fastgate.tar.zst'"
  git cat-file -e "$sha:scripts/bench" 2>/dev/null || die "$commit has no scripts/bench to measure with"
  mkdir -p "$work/tree"
  sh_try "git archive $sha scripts/bench fastgate/reporters | tar -x -C '$work/tree'"
  bench="$work/tree/scripts/bench"
else
  slot_files "$slot" "$work/files"
  say "$(tr -cd '\0' < "$work/files" | wc -c) files from $slot"
  sh_try "tar -C '$slot' --null --verbatim-files-from -T '$work/files' --transform 's,^,fastgate/,S' -c | $pack '$work/fastgate.tar.zst'"
  [[ -d $slot/scripts/bench ]] || die "$slot has no scripts/bench to measure with"
  bench="$slot/scripts/bench"
fi
mkdir -p "$work/bench/scripts"
keep="--exclude=__pycache__ --exclude=.env --exclude=.env.*"
# The benchmark reporters are links into fastgate/reporters, so the archive takes the files they name.
sh_try "tar -C '$bench' $keep --dereference -c . | tar -x -C '$work/bench/scripts'"
if [[ -n ${BENCH_PRIVATE_DIR:-} ]]; then
  private=$(cd "$BENCH_PRIVATE_DIR" 2>/dev/null && pwd -P) || die "BENCH_PRIVATE_DIR is not a folder: $BENCH_PRIVATE_DIR"
  mkdir -p "$work/bench/private"
  # Only the layout scripts/bench reads, and the adapters' own helpers: the folder may hold more.
  sh_try "cd '$private' && find repos configs plans *.py -type f -print0 2>/dev/null | tar $keep --null -T - -c | tar -x -C '$work/bench/private'"
fi
sh_try "tar -C '$work/bench' -c . | $pack '$work/bench.tar.zst'"
archives=("$work/fastgate.tar.zst" "$work/bench.tar.zst")
sources=$(private_sources)
while IFS=$'\t' read -r repo pinned checkout; do
  [[ -n $repo && ( $wanted == all || ,$wanted, == *,"$repo",* ) ]] || continue
  if (( ! DRY )) && "${SSH[@]}" "bash inputs/lab.sh has $repo $pinned"; then continue; fi
  try bash "$BENCH_DIR/clone-source.sh" "$checkout" "$pinned" "$work/$repo"
  sh_try "tar -C '$work' -c '$repo' | $pack '$work/source-$repo.tar.zst'"
  archives+=("$work/source-$repo.tar.zst")
done <<< "$sources"

[[ -z $program ]] || archives+=("$program/fastgate" "$program/build.txt")
step "sending, then $([[ -n $program ]] && echo installing || echo building)"
send "${archives[@]}"
lab push "$label" ${program:+built}
try rm -rf "$work"
ok "pushed $label"
