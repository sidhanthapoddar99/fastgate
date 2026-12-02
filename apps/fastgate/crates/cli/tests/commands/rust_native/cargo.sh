#!/bin/sh
set -eu
case "$1" in
  metadata)
    printf '{"workspace_root":"%s","workspace_members":["fixture"],"packages":[{"id":"fixture","name":"fixture"}]}\n' "$PWD"
    ;;
  clippy)
    shift
    if [ "$1" = "--version" ]; then
      printf 'clippy 0.1.100 (20ddd01716 2026-11-25)\n'
      exit 0
    fi
    test "$CARGO_BUILD_WARNINGS" = deny
    test -n "$CARGO_TARGET_DIR"
    test "$CARGO_TARGET_DIR" != "$PWD/target"
    case " $* " in *' -j '*) ;; *) exit 2 ;; esac
    case " $* " in *' -- '*) exit 2 ;; esac
    if grep -q 'bad-type' src/lib.rs; then
      printf '%s\n' '{"reason":"compiler-message","message":{"message":"mismatched types","code":{"code":"E0308"},"level":"error","spans":[{"file_name":"src/lib.rs","line_start":1,"column_start":1,"is_primary":true}]}}'
      printf '%s\n' '{"reason":"build-finished","success":false}'
      exit 101
    fi
    if grep -q 'warning-only' src/lib.rs; then
      printf '%s\n' '{"reason":"compiler-message","message":{"message":"function is unused","code":{"code":"dead_code"},"level":"warning","spans":[{"file_name":"src/lib.rs","line_start":1,"column_start":1,"is_primary":true}]}}'
    fi
    if grep -q 'change-during-check' src/lib.rs; then
      printf '// modified by fixture compiler\n' >> src/lib.rs
    fi
    if ! grep -q 'no-package' src/lib.rs; then
      printf '{"reason":"compiler-artifact","package_id":"fixture","target":{"src_path":"%s/src/lib.rs","kind":["lib"]}}\n' "$PWD"
    fi
    printf '%s\n' '{"reason":"build-finished","success":true}'
    ;;
  *) exit 2 ;;
esac
