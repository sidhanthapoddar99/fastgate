#!/usr/bin/env bash
# release/merge.sh — `ctl merge <branch>`: land a worktree branch on the default branch, the one way
# work reaches it. Gate the merged tree, then set and commit versions. Land only the exact tree that
# passed or its proven version-only rewrite. It pushes nothing.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/worktree/_git.sh"
source "$CTL_ROOT/scripts/release/_landing.sh"

usage() { print_help "merge" "queue a local landing on the default branch" \
  'merge <branch> [--wait] [--minor[=PART]] [--major[=PART]] [--dry-run] [-h]' \
"With a compatible active pin, returns a landing ID after preflight. Use --wait for the verdict.
The synchronous bootstrap route performs the same Git and version steps in the foreground.

In the worktree that holds <branch>
  1. merges the default branch into <branch> when the branch does not already contain it. A conflict
     stops the run and leaves nothing half merged: merge it in that worktree, then run ctl merge again
  2. gates the clean merged tree with CTL_MERGE=1
  3. sets the version of each part the branch changes (VERSION_PARTS in scripts/release/versions.sh)
     and commits them: a part's patch number goes up when the branch changes a path that ships it,
     or the number --minor or --major names. A version the branch raised by hand is kept. A repo
     with no parts sets none. The landing proves the commit changes only apps/fastgate/VERSION,
     or runs a full uncached gate on the final tree
  4. fast-forwards the main tree's default branch to <branch>, and creates the tag of each part whose
     version is a git tag, such as a Go module's

Options
  --wait           wait for the queued landing's verdict
  --minor[=PART]   raise PART's minor number instead of its patch number; PART may be left out when
                   the repo has one part. Repeat it for several parts
  --major[=PART]   the same for the major number
  --dry-run        print the plan and the versions it would set; change nothing
  -h, --help       show this help

The main tree must hold the default branch with no uncommitted change, and the worktree must be
clean. Read the postsubmit-green commit with fastgate land status --json before a push." \
"It never pushes, never rewrites a commit, and fast-forwards only."; }

branch="" dry=0 wait_args=() version_args=()
while (( $# )); do case "$1" in
  -h|--help) usage; exit 0 ;;
  --dry-run) dry=1 ;;
  --wait) wait_args=(--wait) ;;
  --minor|--major|--minor=*|--major=*) version_args+=("$1") ;;
  -*) die "unknown flag $1" ;;
  *) [[ -z $branch ]] || die "ctl merge lands one branch"; branch="$1" ;;
esac; shift; done
[[ -n $branch ]] || { usage; exit 1; }
if (( ! dry )); then
  # A staged trial keeps its explicit pin and grant for the synchronous route's gate.
  if [[ -n ${FG_CTL_NATIVE_TRIAL_PIN:-} ]]; then
    say "· staged pin trial; using the synchronous merge"
  else
    pin_status=0
    pin=$(landing_queue_binary) || pin_status=$?
    if (( pin_status == 0 )); then
      exec "$pin" land "${wait_args[@]}" "${version_args[@]}" -- "$branch"
    fi
    (( pin_status == 125 )) || exit "$pin_status"
    say "· no capable active pin; using the synchronous merge"
  fi
fi
require_tools git

main_tree=$(wt_main_tree "$CTL_ROOT") || die "cannot find the main tree of this repository"
default=$(wt_default_branch "$main_tree")
[[ $branch != "$default" ]] || die "$branch is the default branch; name the branch to land on it"
wt_branch_exists "$main_tree" "$branch" || die "no branch $branch in this repository"
[[ $(wt_current_branch "$main_tree") == "$default" ]] || die "the main tree ($main_tree) is not on $default; switch it back first"

# The worktree that holds the branch: where its builds are warm and where the gate runs. Every step
# there runs with that worktree as CTL_ROOT, because ctl exports the root of the checkout it ran from.
wt_worktrees "$main_tree" || die "cannot list the worktrees of this repository"
slot=""
for i in "${!WT_LIST_PATH[@]}"; do [[ ${WT_LIST_BRANCH[$i]} != "$branch" ]] || slot=${WT_LIST_PATH[$i]}; done
[[ -n $slot && $slot != "$main_tree" ]] || die "no worktree holds $branch; ctl merge runs where the branch's builds are (ctl worktree create $branch)"
branch_tip=$(wt_commit "$slot" HEAD) || die "cannot read $branch"
landing_require_checkout "$slot" "$branch" "$branch_tip"

if (( ! dry )); then
  require_tools flock
  landing_lock_take
fi
target=$(wt_commit "$main_tree" "$default") || die "cannot read $default"
landing_require_checkout "$main_tree" "$default" "$target"
landing_require_checkout "$slot" "$branch" "$branch_tip"
needs_merge=1; wt_git "$slot" merge-base --is-ancestor "$target" "$branch_tip" && needs_merge=0
step "merge $branch into $default ($(wt_short "$main_tree" "$target"))"
if (( dry )); then
  if (( needs_merge )); then say "  would merge $default into $branch"; else say "  $branch already contains $default"; fi
  say "  versions it would set:"
  (cd "$slot" && export CTL_ROOT="$slot" && bash scripts/release/versions.sh --base "$target" --dry-run ${version_args[@]+"${version_args[@]}"}) | sed 's/^/    /'
  say "  order: gate with CTL_MERGE=1, set and prove versions, then fast-forward $default"
  exit 0
fi

if (( needs_merge )); then
  if ! wt_git "$slot" merge --quiet --no-edit "$target"; then
    wt_git "$slot" merge --abort || true
    die "merging $default into $branch conflicts; merge it in $slot by hand, commit, then run ctl merge $branch again"
  fi
  ok "merged $default into $branch"
fi

version_base=$(wt_commit "$slot" HEAD) || die "cannot read the merged tree"
[[ ${GATE_REUSE:-1} == 0 || ${GATE_REUSE:-1} == 1 ]] || die "GATE_REUSE wants 0 or 1"
count=$(landing_count "$target") || count=24
say "· gate on the merged tree before raising versions"
if (( count >= 24 )) || [[ ${GATE_REUSE:-1} == 0 ]]; then
  say "· full uncached landing gate"
  landing_gate "$version_base" 0 --all --rerun
  next_count=0
else
  landing_gate "$version_base" 1 --delta "$target"
  next_count=$((count + 1))
fi
landing_require_checkout "$main_tree" "$default" "$target"

say "· setting versions"
versions=$(cd "$slot" && export CTL_ROOT="$slot" && bash scripts/release/versions.sh --base "$target" ${version_args[@]+"${version_args[@]}"}) \
  || die "the version step failed; nothing is committed, and $slot holds what it wrote (git -C $slot status)"
# Only the step's own lines, `<part> <old> → <new>`, name the release, because a wrapper around the
# step, such as a memory guard, may print its own report on the same stream.
versions=$(grep -E '^[^ ]+ [^ ]+ → ' <<<"$versions" || true)
sed 's/^/  /' <<<"${versions:-none}"
dirty=$(wt_dirty "$slot") || die "cannot verify which files the version step changed"
landed=$version_base
if [[ -n $dirty ]]; then
  [[ $(wt_current_branch "$slot") == "$branch" && $(wt_commit "$slot" HEAD) == "$version_base" ]] ||
    die "$branch moved during the version step; nothing lands"
  # Before committing, arrange for any interrupted or refused proof to require a full retry.
  landing_remember "$target" 24 || die "cannot record that the version commit is awaiting proof"
  wt_git "$slot" add -A
  wt_git "$slot" commit --quiet -m "Release: $(paste -sd ';' <<<"$versions" | sed 's/;/; /g')"
  landed=$(wt_commit "$slot" HEAD) || die "cannot read the proposed version commit"
  [[ $(wt_commit "$slot" "$landed^") == "$version_base" ]] ||
    die "the version commit did not follow the gated commit; nothing lands"
  ok "committed the versions on $branch"
fi

landing_require_checkout "$slot" "$branch" "$landed"
if [[ $landed != "$version_base" ]]; then
  if (cd "$slot" && python3 "$CTL_ROOT/scripts/release/_version-only.py" commit "$version_base" "$landed"); then
    ok "proved the version-only rewrite"
  else
    say "· version-only proof unavailable, running the full uncached gate on the final tree"
    landing_gate "$landed" 0 --all --rerun
    next_count=0
  fi
fi
landing_require_checkout "$slot" "$branch" "$landed"
landing_require_checkout "$main_tree" "$default" "$target"
wt_git "$main_tree" merge --quiet --ff-only "$landed" || die "$default moved while the gate ran; run ctl merge $branch again"
landing_require_checkout "$main_tree" "$default" "$landed"
if [[ $landed != "$target" || $next_count == 0 ]]; then
  landing_remember "$landed" "$next_count" || warn "could not record this landing; the next landing needs a full gate"
fi
# A part whose version is a git tag gets its tag on the commit that landed, only once the gate passed.
tag_line='^([^ ]+) [^ ]+ → ([^ ]+) \(tag ([^)]+)\)$'
while IFS= read -r line; do
  [[ $line =~ $tag_line ]] || continue
  wt_git "$main_tree" tag -a "${BASH_REMATCH[3]}" -m "${BASH_REMATCH[1]} ${BASH_REMATCH[2]}" || die "could not create the tag ${BASH_REMATCH[3]}"
  ok "tagged ${BASH_REMATCH[3]}"
done <<<"$versions"
ok "$default is at $(wt_short "$main_tree" HEAD) after the synchronous gate"
grep -q '→' <<<"$versions" && say "  record each new version in the changelog or version log the project keeps"
# A repo with release workflows releases on the push: the gate runs in CI, then each workflow
# publishes its part's new version and tags it.
if grep -q '→' <<<"$versions" && compgen -G "$main_tree/.github/workflows/release-*.yml" >/dev/null; then
  say "  the push releases: after the CI gate passes, .github/workflows/release-*.yml publish each new version and tag it"
fi
exit 0
