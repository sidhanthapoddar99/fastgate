#!/usr/bin/env bash
# Exercise the trimmer against disposable targets and simulated gate and Cargo locks.
set -euo pipefail
implementation=scripts/worktree/_trim.sh
controller=scripts/worktree/worktree.sh
repo=${1:?fixture directory required}
slot="$repo/slot-1"
profile="$slot/apps/fastgate/target/debug"
key=$(printf "%064d" 0)
retained="$slot/target/fastgate-build-$key/debug"
legacy="$slot/tools/parity/target/debug"
for p in "$profile" "$retained" "$legacy"; do
  mkdir -p -- "$p"
  : > "$p/.cargo-lock"
done
for p in "$profile" "$retained"; do
  : > "$p/.cargo-build-lock"
  : > "$p/.cargo-artifact-lock"
done
cargo_tag() {
  printf '%s\n' 'Signature: 8a477f597d28d172789f06886806bc55' \
    "# This file is a cache directory tag created by $2." > "${1%/*}/CACHEDIR.TAG"
}
cargo_tag "$profile" cargo
cargo_tag "$retained" fastgate
cargo_tag "$legacy" cargo
unit() {
  local path=$1
  mkdir -p "$path"/{fingerprint,out}
  printf '{}\n' > "$path/fingerprint/$2.json"
  printf 'test artifact\n' > "$path/out/lib-example.rlib"
}
old() { find "$1" -exec touch -h -d '10 days ago' -- {} +; }
unit "$profile/build/project/0000000000000001" lib-project
unit "$profile/build/project/0000000000000002" lib-project
unit "$profile/build/project/0000000000000003" test-bin-project
unit "$profile/build/project/0000000000000004" lib-project
ln -s "$repo" "$profile/build/project/0000000000000004/out/unproved-link"
for hash in 1 2 3 4; do old "$profile/build/project/000000000000000$hash"; done
touch -d '8 days ago' "$profile/build/project/0000000000000002/fingerprint/lib-project.json"
mkdir -p "$profile/incremental"/{project-1,project-2,only-3} "$legacy/.fingerprint"/{used,old}
for i in project-1 project-2 only-3; do printf 'incremental\n' > "$profile/incremental/$i/node"; done
for i in project-1 project-2 only-3; do old "$profile/incremental/$i"; done
touch -d '8 days ago' "$profile/incremental/project-2/node"
printf 'old artifact\n' > "$legacy/.fingerprint/old/artifact"
old "$legacy/.fingerprint/old"
unit "$retained/build/project/0000000000000001" lib-project
unit "$retained/build/project/0000000000000002" lib-project
old "$retained/build/project/0000000000000001"

admin="$repo/git-admin"
checkout_lock="$admin/ctl-gate.lock"
mkdir -p "$admin" "$slot/scripts/gate"
: > "$checkout_lock"
printf '%s\n' 'gate_lock_take() {' '  gate_checkout_busy_take' '}' > "$slot/scripts/gate/_lock.sh"
git() {
  [[ $1 == -C && $2 == "$slot" && $* == *"--show-toplevel --absolute-git-dir" ]] || return 1
  printf '%s\n' "$slot" "$admin"
}
source "$implementation"
say() { printf '%s\n' "$*"; }
warn() { printf '%s\n' "$*" >&2; }
ok() { printf '%s\n' "$*"; }
slot_busy() { return 1; }
WT_DIR=$repo
WT_SLOTS=(1)
discovery=$(wt_cargo_profiles "$slot")
for p in "$profile" "$retained" "$legacy"; do
  if ! grep -Fxq -- "$p" <<< "$discovery"; then
    printf 'Missing Cargo profile %s\n' "$p" >&2
    exit 1
  fi
done
# A gate starts after the busy probe has seen an idle slot. A held shared lock on
# descriptor 9 stays live in the parent when the probe's subshell exits.
exec 9<"$checkout_lock"
slot_busy() { flock -s 9; return 1; }
wt_trim 7 1
if [[ $WT_TRIM_COUNT != 0 ]]; then
  printf 'Race after busy probe left %s candidates while a gate was active\n' "$WT_TRIM_COUNT" >&2
  exit 1
fi
flock -u 9
exec 9<&-
slot_busy() { return 1; }
mv "$checkout_lock" "$admin/lock.saved"
wt_trim 7 1
[[ $WT_TRIM_COUNT == 0 ]]
mv "$admin/lock.saved" "$checkout_lock"
# An external gate cannot take a shared lock even after inventory begins.
findmnt() {
  if flock -sn "$checkout_lock" true; then return 42; fi
  printf '%s\n' /
}
wt_trim 7 1
[[ $WT_TRIM_COUNT == 4 ]]
unset -f findmnt
[[ -d $profile/build/project/0000000000000001 ]]
[[ ! -e $repo/$WT_TRIM_STAMP ]]
exec 8<"$profile/.cargo-build-lock"
flock -x 8
wt_trim 7 1
[[ $WT_TRIM_COUNT == 2 ]]
flock -u 8
# A missing modern lock leaves the profile untouched.
mv "$profile/.cargo-artifact-lock" "$profile/artifact-lock.saved"
wt_trim 7 1
[[ $WT_TRIM_COUNT == 2 ]]
ln -s "$profile/artifact-lock.saved" "$profile/.cargo-artifact-lock"
wt_trim 7 1
[[ $WT_TRIM_COUNT == 2 ]]
unlink "$profile/.cargo-artifact-lock"
mv "$profile/artifact-lock.saved" "$profile/.cargo-artifact-lock"
# Replacement of an acquired lock is detected before using the inventory.
(
  declare -A held_locks=()
  for lock in "${WT_CARGO_LOCKS[@]}"; do _wt_hold_cargo_lock "$profile/$lock"; done
  mv "$profile/.cargo-lock" "$profile/cargo-lock.saved"
  : > "$profile/.cargo-lock"
  if _wt_cargo_locks_unchanged "$profile"; then exit 1; fi
  mv "$profile/cargo-lock.saved" "$profile/.cargo-lock"
)
# A kernel mount entry protects the entire tagged root even without a device change.
mounted="$profile/build/project/0000000000000001/out"
findmnt() { printf '%s\n' / "$mounted"; }
wt_trim 7 1
[[ $WT_TRIM_COUNT == 2 ]]
mounted="$slot/apps"
wt_trim 7 1
if [[ $WT_TRIM_COUNT != 2 ]]; then
  printf 'Mounted ancestor left %s candidates, expected only the two outside it\n' "$WT_TRIM_COUNT" >&2
  exit 1
fi
mounted="$slot/target"
wt_trim 7 1
[[ $WT_TRIM_COUNT == 3 ]]
mounted="$repo"
wt_trim 7 1
[[ $WT_TRIM_COUNT == 4 ]]
unset -f findmnt

# A nested Cargo target under an already tagged target is scratch, not a slot profile.
nested="${profile%/*}/scratch/target/debug"
mkdir -p "$nested/build"
cargo_tag "$nested" cargo
for lock in "${WT_CARGO_LOCKS[@]}"; do : > "$nested/$lock"; done
discovery=$(wt_cargo_profiles "$slot")
if grep -Fxq -- "$nested" <<< "$discovery"; then
  printf 'Unexpected nested target %s\n' "$nested" >&2
  exit 1
fi
# An inaccessible tree invalidates all entries from that metadata scan.
mkdir -p "$profile/incremental/blocked"
chmod 000 "$profile/incremental/blocked"
wt_trim 7 1
[[ $WT_TRIM_COUNT == 3 ]]
chmod 700 "$profile/incremental/blocked"

wt_trim 7 0 1
[[ $WT_TRIM_COUNT == 4 ]]
[[ ! -e $repo/$WT_TRIM_STAMP ]]
wt_trim 7 0
[[ $WT_TRIM_COUNT == 0 ]]
[[ -f $repo/$WT_TRIM_STAMP ]]
[[ ! -e $legacy/.fingerprint/old ]]
[[ ! -e $profile/build/project/0000000000000001 ]]
[[ ! -e $retained/build/project/0000000000000001 ]]
[[ ! -e $profile/incremental/project-1 ]]
for hash in 2 3 4; do [[ -d $profile/build/project/000000000000000$hash ]]; done
[[ -d $profile/incremental/project-2 && -d $profile/incremental/only-3 ]]
[[ -d $retained/build/project/0000000000000002 ]]
[[ -d $legacy/.fingerprint/used && -d $slot ]]

# Prove the timer and the remove path share one trim worker.
grep -Fq 'wt_auto_trim "$n"' "$controller"
source <(sed -n '/^wt_auto_trim() {$/,/^}$/p' "$controller")
WT_TRIM_DAYS=7
history="$repo/schedule"
wt_trim() { printf '%s\n' "$*" >> "$history"; }
wt_trim_due() { return "$due"; }
due=1
wt_auto_trim
[[ ! -e $history ]]
wt_auto_trim 1
[[ $(cat "$history") == '7 0 1' ]]
due=0
wt_auto_trim
[[ $(tail -n1 "$history") == '7 0' ]]
wt_auto_trim 1
[[ $(tail -n1 "$history") == '7 0' ]]
