#!/usr/bin/env bash
# Build the exact tracked source of a landed commit. This worker runs inside the legacy lid.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"
source "$CTL_ROOT/scripts/common/_test-settings.sh"
source "$CTL_ROOT/scripts/gate/_queue.sh"
source "$CTL_ROOT/scripts/gate/_queue-pin.sh"

[[ ${FG_CTL_LEGACY:-} == 1 && ${GATE_LID:-} =~ ^[1-9][0-9]*$ ]] ||
  fg_queue_unavailable "the pin build must run under the legacy guard"
[[ $# == 1 && $1 =~ ^[0-9a-f]{7,40}$ ]] ||
  fg_queue_unavailable "pin needs the git ID of a landed main commit"
commit=$(git rev-parse --verify --end-of-options "$1^{commit}") ||
  fg_queue_unavailable "cannot resolve that commit"
git log --first-parent --format=%H refs/heads/main | grep -Fx -- "$commit" >/dev/null ||
  fg_queue_unavailable "$commit is outside the landed first-parent history of main"
version=$(
  git show "$commit:apps/fast-gate/Cargo.toml" |
    sed -n '/^\[workspace\.package\]$/,/^\[/s/^version = "\([^"]*\)"$/\1/p'
)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
  fg_queue_unavailable "cannot read the landed CLI version"
key="$version-$commit"
fg_queue_open_state
if [[ -e $FG_QUEUE_STATE/pins/$key || -L $FG_QUEUE_STATE/pins/$key ]]; then
  fg_queue_pin "$key" || fg_queue_unavailable "the existing staged pin failed verification"
  say "pin already staged: $key"
  exit 0
fi

# Extract only the tracked landed tree. Abort if the archive names a private environment file.
mkdir -p -- "$CTL_ROOT/logs"
scratch=$(mktemp -d "$CTL_ROOT/logs/gate-pin-XXXXXXXX") ||
  fg_queue_unavailable "cannot create the pin build directory"
incoming=""
trap 'rm -rf -- "$scratch"; if [[ -n $incoming ]]; then rm -rf -- "$incoming"; fi' EXIT
git ls-tree -r -z --name-only "$commit" > "$scratch/paths"
while IFS= read -r -d '' entry; do
  case "/$entry/" in
    */.env/*|*/.cswap/*) fg_queue_unavailable "the landed tree includes a private environment path" ;;
  esac
done < "$scratch/paths"
# Resolve the Rustup entry point from the trusted slot. Rustup then reads the landed
# rust-toolchain.toml without asking mise to trust the temporary source archive.
cargo=$(cd "$CTL_ROOT" && mise which cargo) ||
  fg_queue_unavailable "cannot resolve the slot's installed Cargo"
[[ $cargo == /* && -x $cargo ]] || fg_queue_unavailable "the installed Cargo path is invalid"
mkdir -- "$scratch/source"
git archive --format=tar "$commit" | tar -xf - -C "$scratch/source"
(
  cd "$scratch/source/apps/fast-gate"
  env -u RUSTUP_TOOLCHAIN -u RUSTC -u RUSTC_WRAPPER -u RUSTC_WORKSPACE_WRAPPER \
    -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS PATH="${cargo%/*}:$PATH" "$cargo" build \
    --locked --offline --release --package fast-gate --bin fast-gate --target-dir "$scratch/target"
)
binary="$scratch/target/release/fast-gate"
[[ $(timeout 5s "$binary" --version) == "fast-gate $version" ]] ||
  fg_queue_unavailable "the built CLI version differs from the landed manifest"
incoming=$(mktemp -d "$FG_QUEUE_STATE/pins/.stage-XXXXXXXX")
install -m 0500 -- "$binary" "$incoming/binary"
digest=$(sha256sum -- "$incoming/binary")
printf '%s %s %s\n' "$version" "$commit" "${digest%% *}" > "$incoming/source"
mv -T -- "$incoming" "$FG_QUEUE_STATE/pins/$key"
incoming=""
say "pin staged: $key"
