#!/usr/bin/env bash
# Run the native FUSE and namespace proof through an environment-free copy of ctl's scripts.
if [[ ${BASH_SOURCE[0]} != "$0" ]]; then
    cargo() {
        local compiler
        compiler=$(type -P cargo) || return
        if [[ ${1:-} == test ]]; then
            shift
            case ${FAST_GATE_TEST_FUSE_PROOF:-command} in
                nextest)
                    env -u BASH_ENV "$compiler" test "$@" -p fast-gate-run --lib \
                        retained::tests::nextest_builds_once -- --ignored --nocapture ;;
                listing)
                    env -u BASH_ENV "$compiler" test "$@" -p fast-gate-cache --lib \
                        projected_directory_keys_follow_content -- --ignored --nocapture ;;
                cli)
                    env -u BASH_ENV "$compiler" test "$@" -p fast-gate --test integration \
                        execution::results_cache::a_real_run_reuses -- --ignored --nocapture --test-threads=1 ;;
                provider)
                    env -u BASH_ENV "$compiler" test "$@" -p fast-gate-queue --lib \
                        lanes:: -- --ignored --nocapture \
                        --skip publish_and_exit_fixture --skip check_source_in_entered_namespace \
                        --skip hold_starter_after_mount_fixture ;;
                *)
                    # The integration target also builds the real CLI used as the sealed helper.
                    env -u BASH_ENV "$compiler" test "$@" -p fast-gate --bin fast-gate --test integration \
                        protected_tests::fuse:: -- --ignored --nocapture ;;
            esac
        else
            "$compiler" "$@"
        fi
    }
    return
fi

set -euo pipefail
script=$(realpath -- "${BASH_SOURCE[0]}")
repo=$(git -C "$(dirname -- "$script")" rev-parse --show-toplevel)
cd "$repo"
mkdir -p logs
native=$(mktemp -d "$repo/logs/fuse-cache-ctl.XXXXXX")
trap 'rm -rf -- "$native"' EXIT
git archive HEAD ctl scripts .mise.toml | tar -x -C "$native"
ln -s "$repo/apps" "$native/apps"
export MISE_TRUSTED_CONFIG_PATHS="$native"
export WORKTREE_ONLY=0
export FAST_GATE_TEST_FUSE_PROOF=${1:-command}
if [[ $FAST_GATE_TEST_FUSE_PROOF == command || $FAST_GATE_TEST_FUSE_PROOF == cli ]]; then
    export FAST_GATE_TEST_CACHE_HELPER="$repo/apps/fast-gate/target/debug/fast-gate"
    export FAST_GATE_TEST_CACHE_COMMAND="$native/command"
    cc -nostdlib -static "$(dirname -- "$script")/command.S" -o "$FAST_GATE_TEST_CACHE_COMMAND"
fi
export BASH_ENV="$script"
"$native/ctl" test fast-gate
