#!/bin/sh
set -eu

package_name() {
  sed -n 's/^name = "\(.*\)"$/\1/p' Cargo.toml
}

package_metadata() {
  printf '{"id":"%s","name":"%s","manifest_path":"%s/Cargo.toml","edition":"2024","targets":[{"src_path":"%s/src/lib.rs","edition":"%s"}]}' \
    "$1" "$1" "$2" "$2" "${FG_FIXTURE_CARGO_TARGET_EDITION:-2024}"
}

emit_artifact() {
  artifact_package=$1 artifact_kind=$2 artifact_source=$3 artifact_output=$4 artifact_sidecar=$5
  shift 5
  for input do
    cat -- "$input" >/dev/null
  done
  if [ "${FG_FIXTURE_EXCLUSIVE_ARTIFACTS:-}" = 1 ]; then
    dep_info=$(printf '%s:' "$artifact_output"; printf ' %s' "$@")
    "$PWD/.fastgate-settings/fixture-tools/fixture-create-artifacts" "$artifact_output" "" "$artifact_sidecar" "$dep_info
"
  else
    : > "$artifact_output"
    {
      printf '%s:' "$artifact_output"
      printf ' %s' "$@"
      printf '\n'
    } > "$artifact_sidecar"
  fi
  printf '{"reason":"compiler-artifact","package_id":"%s","target":{"src_path":"%s/%s","kind":["%s"]},"filenames":["%s"]}\n' \
    "$artifact_package" "$PWD" "$artifact_source" "$artifact_kind" "$artifact_output"
}

type_error() {
  printf '{"reason":"compiler-message","message":{"message":"mismatched types","code":{"code":"E0308"},"level":"error","spans":[{"file_name":"%s","line_start":1,"column_start":1,"is_primary":true}]}}\n' "$1"
  printf '%s\n' '{"reason":"build-finished","success":false}'
  exit 101
}

run_build_script() {
  build_script="$CARGO_TARGET_DIR/build_script_build$suffix"
  emit_artifact "$package" custom-build build.rs "$build_script" "$build_script.d" build.rs
  if grep -q 'cargo::rerun-if-changed=generator.mode' build.rs && [ "$(cat generator.mode)" != ready ]; then
    printf '%s\n' 'error: generator.mode must contain ready' >&2
    printf '%s\n' '{"reason":"build-finished","success":false}'
    exit 101
  fi
  if grep -q 'banner.txt' build.rs; then
    out_dir="$CARGO_TARGET_DIR/build/fixture$suffix/out"
    mkdir -p "$out_dir"
    generated="$out_dir/banner.txt"
    printf 'generated banner\n' > "$generated"
  fi
  printf '%s\n' '{"reason":"build-script-executed"}'
}

compile_model() {
  case " $* " in *' --package=app '*) ;; *) exit 2 ;; esac
  if [ "$(wc -c < model/src/flag.bin)" -ne 1 ]; then
    type_error model/src/lib.rs
  fi
  emit_artifact model lib model/src/lib.rs "$CARGO_TARGET_DIR/libmodel-model$suffix.rmeta" \
    "$CARGO_TARGET_DIR/model-model$suffix.d" model/src/lib.rs model/src/flag.bin
}

case "$1" in
  metadata)
    if grep -q 'unreadable-workspace' src/lib.rs; then
      printf '%s\n' 'warning: an earlier note' \
        'error: failed to load manifest for workspace member `vendor/odd`' '' >&2
      exit 101
    fi
    if grep -q 'leaky-workspace' src/lib.rs; then
      printf '\033[1m\033[31merror\033[0m: could not fetch https://fixture:%s@example.invalid/x with %s\n\033[0m\n' \
        url-pass-in-stderr "$FIXTURE_API_TOKEN" >&2
      exit 101
    fi
    package=$(package_name)
    printf '{"workspace_root":"%s","workspace_members":["%s"' "$PWD" "$package"
    if [ "$package" = app ]; then
      cat model/Cargo.toml >/dev/null
      printf ',"model"],"packages":['
      package_metadata model "$PWD/model"
      printf ','
    else
      printf '],"packages":['
    fi
    package_metadata "$package" "$PWD"
    printf ']}\n'
    ;;
  clippy)
    test "$2" = "--version"
    printf 'clippy 0.1.100 (20ddd01716 2026-11-25)\n'
    ;;
  check)
    shift
    # The driver runs through a link that no other kind of call has.
    case "$RUSTC_WORKSPACE_WRAPPER" in */clippy-*/clippy-driver) ;; *) exit 2 ;; esac
    test "$CARGO" = "$0"
    if [ -n "${FG_FIXTURE_CLIPPY_INVOCATIONS:-}" ]; then
      printf '%s\n' clippy >> "$FG_FIXTURE_CLIPPY_INVOCATIONS"
    fi
    test "$CARGO_BUILD_WARNINGS" = deny
    test -z "${RUSTC_WRAPPER+x}"
    test -n "$CARGO_TARGET_DIR"
    test "$CARGO_TARGET_DIR" != "$PWD/target"
    mkdir -p "$CARGO_TARGET_DIR"
    if [ "${FG_FIXTURE_READ_PRIOR_ARTIFACT:-}" = 1 ]; then
      cat -- "$CARGO_TARGET_DIR/previous.rmeta" >/dev/null
    fi
    # With a live jobserver Cargo ignores an explicit job count and warns.
    case " $* " in
      *' -j '*) ;;
      *)
        jobs=${CARGO_MAKEFLAGS##*--jobserver-auth=}
        jobs=${jobs%% *}
        test -p "/proc/self/fd/${jobs%,*}"
        test -p "/proc/self/fd/${jobs#*,}"
        ;;
    esac
    case " $* " in *' -- '*) exit 2 ;; esac
    if grep -q 'another-build-first' src/lib.rs; then
      printf '%s\n' '    Blocking waiting for file lock on build directory' >&2
    fi
    if [ -n "${FG_FIXTURE_MEET:-}" ]; then
      cores=$(sed -n 's/^Cpus_allowed_list:[[:space:]]*//p' /proc/self/status 2>/dev/null || :)
      printf '%s\n%s\n' "$CARGO_TARGET_DIR" "$cores" > "$FG_FIXTURE_MEET/$(package_name) $(nice)"
      wanted=$(sed -n 's|^// fixture-meets: ||p' src/lib.rs)
      tries=0
      while [ "$(ls "$FG_FIXTURE_MEET" | wc -l)" -lt "$wanted" ]; do
        tries=$((tries + 1))
        if [ "$tries" -gt 200 ]; then exit 3; fi
        sleep 0.05
      done
    fi
    # Before any failure, so a check can both fail and move its source.
    if grep -q 'change-during-check' src/lib.rs; then
      printf '// modified by fixture compiler\n' >> src/lib.rs
    fi
    made=$(sed -n 's|^// makes-during-check: ||p' src/lib.rs)
    if [ -n "$made" ] && [ ! -e "$made" ]; then
      mkdir -p "${made%/*}"
      : > "$made"
    fi
    # As a build script that generates a source again on each build.
    if grep -q 'generated-during-check' src/lib.rs; then
      cp src/child.rs .git/generated && cat .git/generated > src/child.rs
    fi
    if grep -q 'exclude-during-check' src/lib.rs; then
      printf '# added by fixture compiler\n' >> .git/info/exclude
    fi
    if grep -q 'bad-type' src/lib.rs ||
      { grep -q 'include_bytes!("flag.bin")' src/lib.rs && [ "$(wc -c < src/flag.bin)" -ne 1 ]; }; then
      type_error src/lib.rs
    fi
    if grep -q 'failed-build-script' src/lib.rs; then
      printf '%s\n' 'warning: fixture@0.0.0: native build warning' 'error: failed to run custom build command' >&2
      printf '%s\n' '{"reason":"build-finished","success":false}'
      exit 101
    fi
    if grep -q 'create-clippy-config' src/lib.rs; then
      printf '# appeared during the command\n' > "$CLIPPY_CONF_DIR/clippy.toml"
    fi
    if grep -q 'warning-only' src/lib.rs; then
      printf '%s\n' '{"reason":"compiler-message","message":{"message":"function is unused","code":{"code":"dead_code"},"level":"warning","spans":[{"file_name":"src/lib.rs","line_start":1,"column_start":1,"is_primary":true}]}}'
    fi
    if ! grep -q 'no-package' src/lib.rs; then
      package=$(package_name)
      suffix=
      if [ "${FG_FIXTURE_EXCLUSIVE_ARTIFACTS:-}" = 1 ]; then
        # Give this invocation only its own output files.
        suffix="-$$"
      fi
      if [ "$package" = app ]; then compile_model "$@"; fi
      generated=
      if [ -f build.rs ]; then run_build_script; fi
      # A `// fixture-deps:` line names the other files rustc would read, as modules or as text.
      # Only these literal, whitespace-free fixture names are accepted as operands.
      set -f
      set -- src/lib.rs src/child.rs $(sed -n 's|^// fixture-deps: ||p' src/lib.rs)
      if grep -q 'include_bytes!("flag.bin")' src/lib.rs; then set -- "$@" src/flag.bin; fi
      if grep -q 'env!("OUT_DIR")' src/lib.rs; then
        test -n "$generated"
        set -- "$@" "$generated"
      fi
      emit_artifact "$package" lib src/lib.rs "$CARGO_TARGET_DIR/libfixture-fixture$suffix.rmeta" \
        "$CARGO_TARGET_DIR/fixture-fixture$suffix.d" "$@"
    fi
    printf '%s\n' '{"reason":"build-finished","success":true}'
    ;;
  *) exit 2 ;;
esac
