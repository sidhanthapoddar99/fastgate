# Where fastgate's Cargo workspace sits inside its repo. Source this file. The workspace moved twice,
# and older commits are still measured, so every layout stays listed, newest first.
FASTGATE_LAYOUTS=(fastgate/ '' apps/fastgate/)

fastgate_workspace() {  # $1 = an unpacked source tree; prints its Cargo workspace folder
  local layout
  for layout in "${FASTGATE_LAYOUTS[@]}"; do
    if [[ -f $1/${layout}VERSION && -f $1/${layout}Cargo.lock ]]; then printf '%s\n' "$1/$layout"; return; fi
  done
  echo "no fastgate workspace in $1" >&2
  return 1
}
