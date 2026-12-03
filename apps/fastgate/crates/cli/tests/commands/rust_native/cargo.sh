#!/bin/sh
set -eu
case "$1" in
  metadata)
    printf '{"workspace_root":"%s","workspace_members":["fixture"],"packages":[{"id":"fixture","name":"fixture","manifest_path":"%s/Cargo.toml","edition":"2024","targets":[{"src_path":"%s/src/lib.rs","edition":"%s"}]}]}\n' "$PWD" "$PWD" "$PWD" "${FG_FIXTURE_CARGO_TARGET_EDITION:-2024}"
    ;;
  clippy)
    shift
    if [ "$1" = "--version" ]; then
      printf 'clippy 0.1.100 (20ddd01716 2026-11-25)\n'
      exit 0
    fi
    test "$CARGO_BUILD_WARNINGS" = deny
    test "${RUSTC_WRAPPER+x}:$RUSTC_WRAPPER" = x:
    test -n "$CARGO_TARGET_DIR"
    test "$CARGO_TARGET_DIR" != "$PWD/target"
    case " $* " in *' -j '*) ;; *) exit 2 ;; esac
    case " $* " in *' -- '*) exit 2 ;; esac
    if grep -q 'bad-type' src/lib.rs; then
      printf '%s\n' '{"reason":"compiler-message","message":{"message":"mismatched types","code":{"code":"E0308"},"level":"error","spans":[{"file_name":"src/lib.rs","line_start":1,"column_start":1,"is_primary":true}]}}'
      printf '%s\n' '{"reason":"build-finished","success":false}'
      exit 101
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
    if grep -q 'change-during-check' src/lib.rs; then
      printf '// modified by fixture compiler\n' >> src/lib.rs
    fi
    if ! grep -q 'no-package' src/lib.rs; then
      output="$CARGO_TARGET_DIR/libfixture-fixture.rmeta"
      : > "$output"
      # A `// fixture-deps:` line names the other files rustc would read, as modules or as text.
      extra=$(sed -n 's|^// fixture-deps: ||p' src/lib.rs | tr '\n' ' ')
      printf '%s: src/lib.rs src/child.rs %s\n' "$output" "$extra" > "$CARGO_TARGET_DIR/fixture-fixture.d"
      printf '{"reason":"compiler-artifact","package_id":"fixture","target":{"src_path":"%s/src/lib.rs","kind":["lib"]},"filenames":["%s"]}\n' "$PWD" "$output"
      if [ -f build.rs ]; then
        build_script="$CARGO_TARGET_DIR/build_script_build"
        : > "$build_script"
        printf '%s: build.rs\n' "$build_script" > "$build_script.d"
        printf '{"reason":"compiler-artifact","package_id":"fixture","target":{"src_path":"%s/build.rs","kind":["custom-build"]},"filenames":["%s"]}\n' "$PWD" "$build_script"
      fi
    fi
    printf '%s\n' '{"reason":"build-finished","success":true}'
    ;;
  *) exit 2 ;;
esac
