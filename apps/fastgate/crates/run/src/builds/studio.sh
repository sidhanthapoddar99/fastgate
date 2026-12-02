# An external Cargo tool or a portable recipe can call this with no routing environment.
forward() {
  # The injected PATH entry belongs to this Cargo call, never to its children.
  local entire=":${PATH-}:" entry="${BASH_SOURCE[0]%/*}"
  entire=${entire//":$entry:"/:}
  entire=${entire#:}
  export PATH=${entire%:}
  exec "$real" "$@"
}
case "${1:-}" in
  test) ;;
  nextest) case "${2:-}" in list|run) ;; *) forward "$@" ;; esac ;;
  *) forward "$@" ;;
esac
[[ -z "${CARGO_BUILD_TARGET:-}${CARGO_BUILD_TARGET_DIR:-}${CARGO_BUILD_BUILD_DIR:-}" ]] || forward "$@"
args=("$@")
chosen=""
named=""
index=-1
style=""
insert=${#args[@]}
for ((i=1; i<${#args[@]}; i++)); do
  case "${args[i]}" in
    --) insert=$i; break ;;
    --target|--target=*|--config|--config=*) forward "$@" ;;
    --manifest-path) [[ -z "$named" && $((i+1)) -lt ${#args[@]} ]] || forward "$@"; named="${args[++i]}" ;;
    --manifest-path=*) [[ -z "$named" ]] || forward "$@"; named="${args[i]#*=}" ;;
    --target-dir)
      [[ $index == -1 && $((i+1)) -lt ${#args[@]} ]] || forward "$@"
      index=$((++i)); chosen="${args[i]}" ;;
    --target-dir=*)
      [[ $index == -1 ]] || forward "$@"
      style="--target-dir="; index=$i; chosen="${args[i]#*=}" ;;
  esac
done
[[ -n "$named" && "$(realpath -e -- "$named" 2>/dev/null)" == "$manifest" ]] || forward "$@"
if [[ $index == -1 ]]; then chosen="${CARGO_TARGET_DIR:-}"; fi
[[ -n "$chosen" && "$(realpath -m -- "$chosen" 2>/dev/null)" == "$expected" ]] || forward "$@"
# Studio may otherwise open its own sibling scope. Reject a managed start that escaped.
if [[ -n "$expected_scope" ]]; then
  IFS= read -r own_scope </proc/self/cgroup || exit 3
  [[ "$own_scope/" == 0::*/"$expected_scope/"* ]] || exit 3
fi
if [[ $index != -1 ]]; then
  args[index]="$style$ram"
else
  args=("${args[@]:0:insert}" --target-dir "$ram" "${args[@]:insert}")
fi
unset CARGO_TARGET_DIR CARGO_BUILD_BUILD_DIR
[[ -f "$marker" && ! -L "$marker" && ! -s "$marker" ]] || (set -C; : >"$marker") || exit 3
forward "${args[@]}"
