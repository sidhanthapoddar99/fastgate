#!/usr/bin/env bash
# Exercise the protected command test through ctl with real read-only fixture mounts.
if [[ ${BASH_SOURCE[0]} != "$0" ]]; then
    cargo() {
        local compiler
        compiler=$(type -P cargo) || return
        if [[ ${1:-} == test ]]; then
            shift
            case ${FAST_GATE_TEST_CACHE_VIEW_CASE:-bind} in
                timeout)
                    env -u BASH_ENV "$compiler" test "$@" -p fast-gate-cache --lib \
                        a_stalled_recheck_cannot_credit -- --ignored --nocapture ;;
                portable)
                    env -u BASH_ENV "$compiler" test "$@" -p fast-gate-cache --lib \
                        a_candidate_input_set_travels -- --ignored --nocapture ;;
                *)
                    env -u BASH_ENV "$compiler" test "$@" -p fast-gate --bin fast-gate \
                        protected_tests::a_protected -- --ignored --nocapture ;;
            esac
        else
            "$compiler" "$@"
        fi
    }
    return
fi

set -euo pipefail
script=$(realpath -- "${BASH_SOURCE[0]}")
cd "$(git -C "$(dirname -- "$script")" rev-parse --show-toplevel)"
mkdir -p logs
fixture=$(mktemp -d "$PWD/logs/protected-cache-test.XXXXXX")
trap 'rm -rf -- "$fixture"' EXIT
mkdir "$fixture/stable" "$fixture/changed" "$fixture/second" "$fixture/listing"
cc -nostdlib -static "$(dirname -- "$script")/command.S" -o "$fixture/stable/command"
cp "$fixture/stable/command" "$fixture/changed/command"
printf A > "$fixture/stable/input"
printf '!' > "$fixture/changed/input"
printf H > "$fixture/stable/hidden"
cp "$fixture/stable/hidden" "$fixture/changed/hidden"
cp "$fixture/stable/"{hidden,input,command} "$fixture/second/"
cp "$fixture/stable/"{hidden,input,command} "$fixture/listing/"
printf N > "$fixture/listing/new"
export FAST_GATE_TEST_CACHE_VIEWS="$fixture"
export FAST_GATE_TEST_CACHE_VIEW_CASE=${1:-bind}
export BASH_ENV="$script"
bwrap --bind / / --dev-bind /dev /dev \
    --ro-bind /dev/null "$PWD/.env" --tmpfs "$HOME/.cswap" \
    --ro-bind "$fixture/stable" "$fixture/stable" \
    --ro-bind "$fixture/second" "$fixture/second" \
    --ro-bind "$fixture/listing" "$fixture/listing" \
    --ro-bind "$fixture/changed" "$fixture/changed" -- ./ctl test fast-gate
