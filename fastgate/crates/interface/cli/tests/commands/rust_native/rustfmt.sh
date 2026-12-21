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
status=0
for file do
  case "$file" in
    *.rs)
      if [ -e .git/format-fails ] || grep -q 'formatter-fault' "$file"; then
        printf '%s\n' "$file"
        status=1
      fi
      ;;
  esac
done
exit "$status"
