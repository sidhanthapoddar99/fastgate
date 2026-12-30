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
verbose=false
case " $* " in *' --verbose '*) verbose=true ;; esac
if [ -n "${FG_FIXTURE_RUSTFMT_SILENT:-}" ]; then verbose=false; fi
for file do
  case "$file" in
    *.rs)
      config=${file%/*}/rustfmt.toml
      if [ ! -f "$config" ]; then config=rustfmt.toml; fi
      if [ -f "$config" ]; then
        if "$verbose"; then printf 'Using rustfmt config file %s for %s/%s\n' "$config" "$PWD" "$file"; fi
        if grep -q 'disable_all_formatting = true' "$config"; then continue; fi
      fi
      if grep -q 'formatter-skip' "$file"; then continue; fi
      if "$verbose"; then printf 'Formatting %s\n' "$file"; fi
      if grep -q 'formatter-crash' "$file"; then exit 3; fi
      if [ -e .git/format-fails ] || grep -q 'formatter-fault' "$file" ||
        { grep -q 'wide-line' "$file" && grep -qs 'max_width = 20' "$config"; }; then
        printf '%s\n' "$file"
        status=1
      fi
      ;;
  esac
done
if "$verbose"; then
  printf 'Spent 0.001 secs in the parsing phase, and 0.002 secs in the formatting phase\n'
fi
exit "$status"
