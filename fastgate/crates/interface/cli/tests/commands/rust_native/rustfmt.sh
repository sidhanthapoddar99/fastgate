#!/bin/sh
set -eu
if [ "$1" = "--version" ]; then
  printf 'rustfmt 1.11.0-stable (20ddd01716 2026-11-25)\n'
  exit 0
fi
case " $* " in *' skip_children=true '*) ;; *) exit 2 ;; esac
edition=${FG_FIXTURE_RUSTFMT_EDITION-2024}
if [ -n "$edition" ]; then
  case " $* " in *" --edition=$edition "*) ;; *) exit 2 ;; esac
else
  case " $* " in *' --edition='*) exit 2 ;; esac
fi
if [ -n "${FG_FIXTURE_RUSTFMT_MEET:-}" ]; then
  # Each call leaves its name and goes on once another call runs beside it.
  : > "$FG_FIXTURE_RUSTFMT_MEET/$$"
  tries=0
  while [ "$(ls "$FG_FIXTURE_RUSTFMT_MEET" | wc -l)" -lt 2 ]; do
    tries=$((tries + 1))
    if [ "$tries" -gt 200 ]; then exit 3; fi
    sleep 0.05
  done
fi
status=0
for file do
  case "$file" in
    *.rs)
      if grep -q 'formatter-crash' "$file"; then exit 3; fi
      if [ -e .git/format-fails ] || grep -q 'formatter-fault' "$file"; then
        printf '%s\n' "$file"
        status=1
      fi
      ;;
  esac
done
exit "$status"
