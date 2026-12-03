#!/usr/bin/env bash
# scripts/worktree/_trim.sh — `ctl worktree trim`: delete the Cargo build outputs that no build used
# for N days, in every slot. SOURCE it after _busy.sh, and hold the pool lock.
#
# WHY. Cargo never deletes an old output, so a slot that lives for good keeps every build of every
# branch it carried. Deleting whole target folders makes the next build rewrite all of them, so the
# trim deletes by age, entry by entry, and keeps everything a build still uses.
#
# SCOPE. Only the entries of deps/, build/, .fingerprint/ and incremental/ inside a Cargo profile
# folder: <target>/<profile> or <target>/<triple>/<profile>, beside the CACHEDIR.TAG that Cargo
# writes. Never sources, .env, data/, logs/, node_modules/ or .venv/, and never a profile's own files,
# such as an uplifted binary. An entry goes when the newest read and the newest write of everything in
# it are older than N days. A file counts its access time and its modification time. A folder counts
# only its modification time, because walking it (this scan, du, ctl worktree list) sets its access
# time. A file with another hard link frees nothing. Cargo rebuilds a unit whose output or fingerprint
# is missing, so a trimmed entry costs one rebuild and nothing else.
#
# SAFETY. A slot where a process ctl started or a gate still runs is skipped whole (slot_busy with
# builds). Its containers do not hold it back, because they read no build output. A profile whose
# locks a running Cargo holds is skipped too, because a build outside ctl, such as an editor's
# cargo check, may be writing there. Keep the locks held while trimming, so no Cargo build
# starts there halfway.

WT_TRIM_PARTS=(deps build .fingerprint incremental)
WT_CARGO_LOCKS=(.cargo-lock .cargo-artifact-lock .cargo-build-lock)
WT_TRIM_EVERY_DAYS=7        # create and remove scan the pool when the last scan is older than this
WT_TRIM_STAMP=.trim-stamp   # in .worktrees/; its modification time is the last real trim

# wt_trim_due — 0 when the last trim is more than WT_TRIM_EVERY_DAYS old, or there was none
wt_trim_due() {
  [[ -e $WT_DIR/$WT_TRIM_STAMP ]] || return 0
  [[ -n $(find "$WT_DIR/$WT_TRIM_STAMP" -mmin +$(( WT_TRIM_EVERY_DAYS * 1440 )) 2>/dev/null) ]]
}

# Recognize Cargo's cache tag and the retained build roots that fastgate owns.
_wt_profile_tag() {
  local root=$1 slot=$2 tag=$1/CACHEDIR.TAG signature writer
  [[ -d $root && -O $root && ! -L $root && -f $tag && -O $tag && ! -L $tag ]] || return 1
  {
    IFS= read -r signature && IFS= read -r writer
  } < "$tag" || return 1
  [[ $signature == "Signature: 8a477f597d28d172789f06886806bc55" ]] || return 1
  [[ $writer == "# This file is a cache directory tag created by cargo." ]] && return 0
  [[ $writer == "# This file is a cache directory tag created by fastgate." &&
     ${root%/*} == "$slot/target" && ${root##*/} =~ ^fastgate-build-[0-9a-f]{64}$ ]]
}

_wt_profile_root() {
  local profile=$1 slot=$2 parent=${1%/*} root ancestor
  [[ -d $profile && -O $profile && $profile != *$'\n'* &&
     $(realpath -e -- "$profile") == "$profile" ]] || return 1
  for root in "$parent" "${parent%/*}"; do
    _wt_profile_tag "$root" "$slot" || continue
    ancestor=${root%/*}
    while [[ $ancestor == "$slot" || $ancestor == "$slot"/* ]]; do
      if _wt_profile_tag "$ancestor" "$slot"; then return 1; fi
      ancestor=${ancestor%/*}
    done
    printf '%s\n' "$root"
    return 0
  done
  return 1
}

# wt_cargo_profiles <slot folder> — print profiles from outermost Cargo targets only.
wt_cargo_profiles() {
  local slot=$1 marker profile previous
  local -A profiles=()
  while IFS= read -r -d '' marker; do profiles["${marker%/*}"]=1; done < <(
    find "$slot" -xdev -mindepth 1 \( -path "$slot/data" -o -path "$slot/logs" \
      -o -name .git -o -name node_modules -o -name .venv -o -name deps -o -name incremental \) -prune \
      -o -type d -name .fingerprint -print0 -prune \
      -o -type f -name .cargo-build-lock -print0 2>/dev/null)
  for profile in "${!profiles[@]}"; do
    [[ -O $profile && ! -L $profile ]] || continue
    for previous in "${!profiles[@]}"; do [[ $profile != "$previous"/build/* ]] || continue 2; done
    if _wt_profile_root "$profile" "$slot" >/dev/null; then printf '%s\n' "$profile"; fi
  done
  return 0
}

# Refuse mounts on the way from the slot to the output root or under the output root.
# Device numbers cannot prove that a same-device bind mount stays inside the slot.
_wt_root_unmounted() {
  local slot=$1 root=$2 mounts encoded path
  mounts=$(findmnt --kernel --raw --noheadings --output TARGET) || return 1
  [[ -n $mounts ]] || return 1
  while IFS= read -r encoded; do
    printf -v path '%b' "$encoded"
    [[ $path != "$root" && $path != "$root"/* ]] || return 1
    if [[ $path == "$slot" || $path == "$slot"/* ]]; then
      [[ $root != "$path"/* ]] || return 1
    fi
  done <<< "$mounts"
}

# Print the stale entries from one complete metadata scan. Group modern Cargo build units by
# package and fingerprint kind, and retain their most recently used unit even after the age cutoff.
_wt_old_entries() (
  set -o pipefail
  local folder=$1 cutoff=$2 layout=$3 device
  device=$(stat -c '%d' -- "$folder") || return
  LC_ALL=C find "$folder" -xdev -mindepth 1 -printf '%y\t%U\t%D\t%n\t%b\t%A@\t%T@\t%i\t%P\0' |
    LC_ALL=C awk -F '\t' -v "cut=$cutoff" -v "device=$device" -v "owner=$EUID" -v "layout=$layout" '
    BEGIN { RS = "\0" }
    {
      # Read the relative pathname from the tail, which may itself contain a tab.
      relative = $0
      for (i = 0; i < 8; i++) sub(/^[^\t]*\t/, "", relative)
      n = split(relative, part, "/")
      if (part[1] !~ /^[[:alnum:]_.+-]+$/ || part[1] == "." || part[1] == "..") next
      key = part[1]
      if (layout == "build") {
        if (n < 2 || length(part[2]) != 16 || part[2] !~ /^[0-9a-f]+$/) next
        key = key "/" part[2]
        if (n == 2 && $1 == "d") inode[key] = $8
        if (n == 3 && $1 == "d" && (part[3] == "out" || part[3] == "run"))
          payload[key] = 1
        if (n == 4 && part[3] == "fingerprint" && $1 == "f" &&
            part[4] ~ /^[[:alnum:]_+-]+\.json$/) {
          group[key] = part[1] "/" part[4]
          fingerprints[key]++
        }
      } else if (layout == "incremental") {
        group[key] = key
        sub(/-[0-9a-z]+$/, "", group[key])
        fingerprints[key] = 1
      }
      if (layout != "build" && n == 1) inode[key] = $8
      if (($1 != "d" && $1 != "f") || $2 != owner || $3 != device) blocked[key] = 1
      t = ($1 == "d" || $6 + 0 < $7 + 0) ? $7 + 0 : $6 + 0
      if (!(key in newest) || t > newest[key]) newest[key] = t
      if ($1 == "f" && $4 == 1) freed[key] += $5 * 512
    }
    END {
      for (key in newest)
        if (!blocked[key] && inode[key] && fingerprints[key] == 1 &&
            (layout != "build" || payload[key]) && newest[key] > warm[group[key]])
          warm[group[key]] = newest[key]
      for (key in newest)
        if (!blocked[key] && inode[key] && newest[key] < cut &&
            (layout != "build" || payload[key]) &&
            (layout == "legacy" || (fingerprints[key] == 1 && newest[key] < warm[group[key]])))
          printf "%.0f\t%s\t%s\n", freed[key], inode[key], key
    }'
)

_wt_lock_current() {
  local path=$1 descriptor=$2
  [[ -n $descriptor && -f $path && -O $path && ! -L $path &&
     $path -ef /proc/self/fd/$descriptor ]]
}

# Acquire an existing lock without writing its file. The opened descriptor must still be
# the lock reached by the name after flock returns.
_wt_open_exclusive_lock() {
  local path=$1 output=$2 opened
  [[ -f $path && -O $path && ! -L $path ]] || return 1
  { exec {opened}<"$path"; } 2>/dev/null || return 1
  if ! flock -n -x "$opened" || ! _wt_lock_current "$path" "$opened"; then
    exec {opened}<&-
    return 1
  fi
  printf -v "$output" '%s' "$opened"
}

_wt_hold_cargo_lock() {
  local path=$1 descriptor
  _wt_open_exclusive_lock "$path" descriptor || return 1
  held_locks["${path##*/}"]=$descriptor
}

# CTL takes this checkout's lock before waiting or starting its build or tests. An old
# branch or a missing lock cannot prove that a gate will obey an exclusive lock here.
_wt_hold_gate_lock() {
  local slot=$1 protocol=$1/scripts/gate/_lock.sh identity git_dir
  [[ -f $protocol && -O $protocol && ! -L $protocol ]] || return 1
  grep -Fxq -- '  gate_checkout_busy_take' "$protocol" || return 1
  identity=$(unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR
             git -C "$slot" rev-parse --show-toplevel --absolute-git-dir 2>/dev/null) || return 1
  [[ ${identity%%$'\n'*} == "$slot" ]] || return 1
  git_dir=${identity#*$'\n'}
  [[ $git_dir == /* && $git_dir != *$'\n'* && -d $git_dir && -O $git_dir &&
     $(realpath -e -- "$git_dir") == "$git_dir" ]] || return 1
  trim_gate_lock="$git_dir/ctl-gate.lock"
  _wt_open_exclusive_lock "$trim_gate_lock" trim_gate_fd
}

_wt_cargo_locks_unchanged() {
  local profile=$1 lock path fd
  for lock in "${WT_CARGO_LOCKS[@]}"; do
    path="$profile/$lock" fd=${held_locks[$lock]:-}
    if [[ -n $fd ]]; then
      _wt_lock_current "$path" "$fd" || return 1
    else
      [[ ! -e $path && ! -L $path ]] || return 1
    fi
  done
}

# Trim only a complete scan. Report unreadable parts and failed removals without counting them.
_wt_trim_part() {
  local folder=$1 cutoff=$2 dry=$3 layout=$4 rows bytes inode entry
  [[ -d $folder && -O $folder && ! -L $folder ]] || return 0
  if ! rows=$(_wt_old_entries "$folder" "$cutoff" "$layout" 2>/dev/null); then
    warn "trim skipped $folder because its entries could not be read"
    return 0
  fi
  while IFS=$'\t' read -r bytes inode entry; do
    [[ -n $entry && -O $folder/$entry && ! -L $folder/$entry &&
       $(stat -c '%i' -- "$folder/$entry" 2>/dev/null) == "$inode" ]] || continue
    if ! _wt_lock_current "$trim_gate_lock" "$trim_gate_fd" ||
       ! _wt_cargo_locks_unchanged "${folder%/*}"; then
      warn "trim skipped the rest of $folder because a gate or Cargo lock changed"
      return 0
    fi
    if (( ! dry )) && ! rm -rf --one-file-system -- "${folder:?}/$entry"; then
      warn "trim could not remove $folder/$entry"
      continue
    fi
    freed=$(( freed + bytes )) count=$(( count + 1 ))
  done <<< "$rows"
}

# A retained split build must have its build lock. Its optional artifact and legacy locks
# may instead be in the final Cargo target. Ordinary modern profiles require all three.
_wt_hold_profile_locks() {
  local profile=$1 lock path required
  for lock in "${WT_CARGO_LOCKS[@]}"; do
    path="$profile/$lock"
    required=0
    if [[ $root_kind == retained && $lock == .cargo-build-lock ||
          $root_kind == cargo && ( $modern == 1 || $lock == .cargo-lock ) ]]; then required=1; fi
    [[ $required == 1 || -e $path || -L $path ]] || continue
    if ! _wt_hold_cargo_lock "$path"; then
      say "  $label: skipped, its $lock is held or cannot be verified"
      return 1
    fi
  done
  _wt_cargo_locks_unchanged "$profile"
}

wt_trim_profile() {
  local label=$1 slot=$2 profile=$3 cutoff=$4 dry=$5 root root_kind=cargo fd part layout count=0 freed=0
  local -A held_locks=()
  local modern=0 verb=freed
  if (( dry )); then verb="would free"; fi
  root=$(_wt_profile_root "$profile" "$slot") || return 0
  if [[ ${root%/*} == "$slot/target" && ${root##*/} =~ ^fastgate-build-[0-9a-f]{64}$ ]]; then
    root_kind=retained
  fi
  if [[ -e $profile/.cargo-build-lock || -L $profile/.cargo-build-lock || $root_kind == retained ]]; then
    modern=1
  fi
  if _wt_lock_current "$trim_gate_lock" "$trim_gate_fd" &&
     _wt_hold_profile_locks "$profile"; then
    if _wt_root_unmounted "$slot" "$root"; then
      for part in "${WT_TRIM_PARTS[@]}"; do
        layout=legacy
        if (( modern )) && [[ $part == build || $part == incremental ]]; then layout=$part; fi
        _wt_trim_part "$profile/$part" "$cutoff" "$dry" "$layout"
      done
    else
      say "  $label: skipped, its build root contains a mount or cannot be verified"
    fi
  fi
  for fd in "${held_locks[@]}"; do exec {fd}<&-; done
  if (( count )); then say "  $label: $count output(s), $verb $(wt_human "$freed")"; fi
  WT_TRIM_COUNT=$(( WT_TRIM_COUNT + count )) WT_TRIM_BYTES=$(( WT_TRIM_BYTES + freed ))
}

# wt_trim <days> <dry> [slot number] — trim the pool or one slot, with dry=1 only counting
wt_trim() {
  local days=$1 dry=$2 selected=${3:-} n slot cutoff reasons profile trim_gate_lock trim_gate_fd
  cutoff=$(( $(date +%s) - days * 86400 ))
  WT_TRIM_COUNT=0 WT_TRIM_BYTES=0
  for n in ${WT_SLOTS[@]+"${WT_SLOTS[@]}"}; do
    [[ -z $selected || $n == "$selected" ]] || continue
    slot="$WT_DIR/slot-$n"
    [[ -d $slot ]] || continue
    # A dev loop, build or gate running there could lose outputs halfway, so a slot in use waits.
    if reasons=$(slot_busy "$slot" builds); then warn "trim skipped slot-$n, which is in use: ${reasons//$'\n'/; }"; continue; fi
    if ! _wt_hold_gate_lock "$slot"; then
      warn "trim skipped slot-$n because its checkout gate lock is held or cannot be verified"
      continue
    fi
    while IFS= read -r profile; do
      [[ -z $profile ]] || wt_trim_profile "slot-$n/${profile#"$slot"/}" "$slot" "$profile" "$cutoff" "$dry"
    done < <(wt_cargo_profiles "$slot")
    exec {trim_gate_fd}<&-
  done
  if (( dry )); then
    ok "trim, dry run: $WT_TRIM_COUNT Cargo output(s) unused for $days day(s) would free $(wt_human "$WT_TRIM_BYTES"); nothing deleted"
  else
    if [[ -z $selected ]]; then
      local stamp="$WT_DIR/$WT_TRIM_STAMP"
      [[ -e $stamp || -L $stamp ]] || ( set -o noclobber; : > "$stamp" ) || return 1
      [[ -f $stamp && -O $stamp && ! -L $stamp ]] && touch -h -- "$stamp" || return 1
    fi
    ok "trim: deleted $WT_TRIM_COUNT Cargo output(s) unused for $days day(s), freed $(wt_human "$WT_TRIM_BYTES")"
  fi
}

wt_human() { numfmt --to=iec --suffix=B "$1" 2>/dev/null || printf '%s bytes' "$1"; }
