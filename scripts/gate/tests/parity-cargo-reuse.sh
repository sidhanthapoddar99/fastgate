#!/usr/bin/env bash
# Run under ./ctl gate-queue run -- mise exec -- bash scripts/gate/tests/parity-cargo-reuse.sh.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd -P)
scratch=$(mktemp -d "$root/logs/parity-cargo-reuse.XXXXXXXX")
trap 'rm -f -- "$scratch/"{artifacts,stderr,rebuilt}; rmdir -- "$scratch"' EXIT

cargo_directories() (
  cd -- "$root/$1"
  cargo metadata --locked --offline --no-deps --format-version=1 |
    jq -er '
      [.target_directory, (.build_directory // .target_directory)]
      | if all(.[]; type == "string" and startswith("/")) then .[]
        else error("Cargo metadata has no absolute artifact directories") end
    ' |
    while IFS= read -r directory; do realpath -m -- "$directory"; done
)

build() {
  local project=$1
  if ! (cd -- "$root/$project" && cargo test --locked --offline --no-run --message-format=json) \
    >"$scratch/artifacts" 2>"$scratch/stderr"; then
    cat -- "$scratch/stderr" >&2
    jq -r 'select(.reason == "compiler-message") | .message.rendered // empty' \
      "$scratch/artifacts" >&2
    return 1
  fi
  jq -sr --arg source "$root/apps/fastgate/crates/" '
    map(select(.reason == "compiler-artifact" and (.target.kind | index("lib"))
      and (.target.src_path | startswith($source))))
    | if length == 0 then error("Cargo reported no fastgate library artifacts")
      else .[] | select(.fresh != true) | .target.name end
  ' "$scratch/artifacts" | sort -u >"$scratch/rebuilt"
}

verify() {
  local project=$1 preceding=$2
  build "$project" || return
  if [[ -s $scratch/rebuilt ]]; then
    printf '%s recompiled fastgate libraries after %s:\n' "$project" "$preceding" >&2
    cat -- "$scratch/rebuilt" >&2
    return 1
  fi
  printf '%s reused every fastgate library after %s\n' "$project" "$preceding"
}

app_dirs=$(cargo_directories apps/fastgate)
parity_dirs=$(cargo_directories tools/parity)
if [[ $app_dirs != "$parity_dirs" ]]; then
  printf 'App and parity use different Cargo target or build directories.\n' >&2
  exit 1
fi

# Warm both feature graphs so an artifact unique to a package does not count as eviction.
build tools/parity
build apps/fastgate
status=0
verify tools/parity apps/fastgate || status=1
verify apps/fastgate tools/parity || status=1
exit "$status"
