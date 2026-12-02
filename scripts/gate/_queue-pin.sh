#!/usr/bin/env bash
# Validate the local pin before handing it any branch work.

OLD_PIN_NAME=fast-gate

fg_queue_private_dir() {
  [[ -d $1 && -O $1 && ! -L $1 && $(stat -c %a -- "$1") == 700 ]]
}

fg_queue_file() {
  local mode
  [[ -f $1 && -O $1 && ! -L $1 ]] || return 1
  mode=$(stat -c %a -- "$1") || return 1
  (( (8#$mode & 022) == 0 ))
}

fg_queue_open_state() {
  FG_QUEUE_STATE=$(fg_queue_state) || fg_queue_unavailable "cannot find the account's pin directory"
  umask 077
  mkdir -p -- "$FG_QUEUE_STATE" || fg_queue_unavailable "cannot create the private pin directory"
  fg_queue_private_dir "$FG_QUEUE_STATE" ||
    fg_queue_unavailable "pin directory must be an owned mode-0700 directory: $FG_QUEUE_STATE"
  local dir
  for dir in pending receipts pins; do
    mkdir -p -- "$FG_QUEUE_STATE/$dir"
    fg_queue_private_dir "$FG_QUEUE_STATE/$dir" || fg_queue_unavailable "untrusted directory $dir"
  done
  fg_queue_open_lock mode
}

fg_queue_open_lock() {
  local lock="$FG_QUEUE_STATE/$1.lock"
  if [[ ! -e $lock && ! -L $lock ]]; then (set -o noclobber; : > "$lock") 2>/dev/null || true; fi
  fg_queue_file "$lock" || fg_queue_unavailable "untrusted $1 lock"
}

fg_queue_pin() {
  local key=$1 directory version commit digest extra observed reported name
  [[ $key =~ ^[0-9]+\.[0-9]+\.[0-9]+-[0-9a-f]{40}$ ]] || return 1
  directory="$FG_QUEUE_STATE/pins/$key"
  fg_queue_private_dir "$directory" && fg_queue_file "$directory/binary" &&
    fg_queue_file "$directory/source" && [[ -x $directory/binary ]] || return 1
  IFS=' ' read -r version commit digest extra < "$directory/source" || return 1
  [[ "$version-$commit" == "$key" && $digest =~ ^[0-9a-f]{64}$ && -z $extra ]] || return 1
  observed=$(sha256sum -- "$directory/binary") || return 1
  [[ ${observed%% *} == "$digest" ]] || return 1
  reported=$(timeout 5s "$directory/binary" --version) || return 1
  case "$reported" in
    "fastgate $version") name=fastgate ;;
    "$OLD_PIN_NAME $version") name=$OLD_PIN_NAME ;;
    *) return 1 ;;
  esac
  FG_QUEUE_BINARY="$directory/binary"
  FG_QUEUE_PIN_COMMIT="$commit"
  FG_QUEUE_PIN_NAME="$name"
}

fg_queue_pin_has_test_cache() {
  # Older adapters key the tracing exceptions on the old package and binary names.
  [[ $FG_QUEUE_PIN_NAME == fastgate ]] &&
    git -C "$1" merge-base --is-ancestor bf0ec96dc34e7ea2d48653e011fddbcbcbc0b8b4 "$FG_QUEUE_PIN_COMMIT" 2>/dev/null
}

fg_queue_profile() {
  local key=$1 width=$2 memory=$3
  [[ $width =~ ^[1-9][0-9]{0,3}$ && $memory =~ ^[1-9][0-9]{0,8}$ ]] &&
    (( memory >= TEST_MEMORY_MIN_MIB )) || return 1
  fg_queue_pin "$key" || return 1
  FG_QUEUE_PROFILE_WIDTH=$width
  FG_QUEUE_PROFILE_MEMORY=$memory
}

fg_queue_active_pin() {
  local key width memory extra record="$FG_QUEUE_STATE/active"
  fg_queue_file "$record" || return 1
  # Deactivation can move this record even while a reader holds mode.lock.
  # After a successful open, the snapshot survives that rename.
  { IFS=' ' read -r key width memory extra < "$record"; } 2>/dev/null || return 1
  [[ -z $extra ]] && fg_queue_profile "$key" "$width" "$memory"
}
