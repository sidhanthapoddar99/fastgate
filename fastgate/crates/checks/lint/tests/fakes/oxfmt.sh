#!/bin/sh
# A stand-in for oxfmt 0.80: every file holding `ugly` would change. It answers --list-different
# and --check as oxfmt does, skips `.py`, `.png` and `.sh` files as kinds it cannot format, or the
# files the extended regex in `skips` names, as its ignore rules would, and with `state` set to
# `ignored` says that ignore rules excluded every file.
printf 'argv: %s\n' "$*" >> calls.log
if [ "$1" = "--version" ]; then echo "Version: 0.80.0"; exit 0; fi
check=0 paths="" next=""
for a in "$@"; do
  case "$next" in skip) next=""; continue ;; esac
  case "$a" in
    --check) check=1 ;;
    --threads) next=skip ;;
    --ignore-path=*) if [ "${fixture_recorded:-}" = 1 ]; then
      cat "${a#*=}" >/dev/null || exit 2
    fi ;;
    -*) ;;
    *) paths="$paths $a" ;;
  esac
done
files=$(for p in $paths; do
  if [ -d "$p" ]; then find "$p" -type f; elif [ -e "$p" ]; then echo "$p"; fi
done | sed 's|^\./||' | grep -v -E "$(cat skips 2>/dev/null || echo '\.py$|\.png$|\.sh$')" \
  | grep -v -e 'calls\.log' -e '^state$' -e '^skips$' | sort)
[ $check = 1 ] && printf 'Checking formatting...\n\n'
if [ "$(cat state 2>/dev/null)" = ignored ] || [ -z "$files" ]; then
  echo "Expected at least one target file. All matched files may have been excluded by ignore rules." >&2
  exit 2
fi
n=0 bad=0
fixture_format() {
  [ "${fixture_recorded:-}" = 1 ] || return 1
  if grep -Fqs 'singleQuote: true' oxfmt.config.mts; then
    grep -Fq '"' "$1"
  elif grep -Fqs '"sortTailwindcss"' .oxfmtrc.json && grep -Fqs -- '--color-brand:' theme.css; then
    grep -Fq 'bg-brand block' "$1"
  else
    return 1
  fi
}
for f in $files; do
  n=$((n + 1))
  if grep -q ugly "$f" || fixture_format "$f"; then
    bad=$((bad + 1))
    if [ $check = 1 ]; then echo "$f (0ms)"; else echo "$f"; fi
  fi
done
if [ $check = 1 ]; then
  if [ $bad -gt 0 ]; then printf '\nFormat issues found in above %s files. Run without `--check` to fix.\n' $bad
  else echo "All matched files use the correct format."; fi
  echo "Finished in 0ms on $n files using 1 threads."
fi
[ $bad -gt 0 ] && exit 1
exit 0
