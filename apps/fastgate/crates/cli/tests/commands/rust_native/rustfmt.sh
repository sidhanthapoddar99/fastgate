#!/bin/sh
set -eu
if [ "$1" = "--version" ]; then
  printf 'rustfmt 1.11.0-stable (20ddd01716 2026-11-25)\n'
  exit 0
fi
case " $* " in *' --edition=2024 '*' skip_children=true '*) ;; *) exit 2 ;; esac
status=0
for file do
  case "$file" in
    *.rs)
      if grep -q 'formatter-fault' "$file"; then
        printf '%s\n' "$file"
        status=1
      fi
      ;;
  esac
done
exit "$status"
