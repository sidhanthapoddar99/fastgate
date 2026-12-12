#!/bin/sh
# A stand-in for Ruff 0.17. It prints `version.txt` for --version, lists its files for
# --show-files, and otherwise reports one F401 finding per file that holds the word in
# `--config FILE`, or `bad`. A file importing `foo` is bad once a folder `foo` sits beside it, as
# Ruff's import sorting reads the tree. `state` makes it crash, die, print garbage or edit files.
printf 'argv: %s\n' "$*" >> calls.log
if [ "$1" = "--version" ]; then cat version.txt 2>/dev/null || echo "ruff 0.17.6"; exit 0; fi
[ -n "$RAYON_NUM_THREADS" ] && printf 'rayon: %s\n' "$RAYON_NUM_THREADS" >> calls.log
show=0 word=bad paths="" next=""
for a in "$@"; do
  case "$next" in config) word=$(cat "$a"); next=""; continue ;; skip) next=""; continue ;; esac
  case "$a" in
    --show-files) show=1 ;;
    --config) next=config ;;
    --output-format) next=skip ;;
    -*|check) ;;
    *) paths="$paths $a" ;;
  esac
done
[ -z "$paths" ] && paths="."
files=$(for p in $paths; do
  if [ -d "$p" ]; then find "$p" -type f \( -name '*.py' -o -name pyproject.toml \); elif [ -e "$p" ]; then echo "$p"; fi
done | sed 's|^\./||' | sort)
if [ $show = 1 ]; then for f in $files; do echo "$(pwd)/$f"; done; exit 0; fi
case "$(cat state 2>/dev/null)" in
  crash) echo "error: boom" >&2; exit 2 ;;
  signal) kill -9 $$ ;;
  garbage) echo "not json"; exit 0 ;;
  exit7) echo "[]"; exit 7 ;;
  # Written through the same file, because BSD sed reads `-i`'s next word as a backup suffix.
  edit) for f in $files; do t=$(sed 's/bad/fixed/' "$f") && printf '%s\n' "$t" > "$f"; done; echo "[]"; exit 0 ;;
esac
out="" code=0 checked=0
for f in $files; do
  case "$f" in
    *.py) ;;
    pyproject.toml|*/pyproject.toml) [ "$(cat state 2>/dev/null)" != skip-toml ] || continue ;;
    *) continue ;;
  esac
  printf '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: %s/%s\n' "$(pwd)" "$f" >&2
  checked=$((checked + 1))
  hit=0
  grep -q "$word" "$f" && hit=1
  grep -q "import foo" "$f" && [ -d "$(dirname "$f")/foo" ] && hit=1
  if [ $hit = 1 ]; then
    item="{\"code\":\"F401\",\"filename\":\"$(pwd)/$f\",\"location\":{\"row\":1,\"column\":1},\"message\":\"bad\",\"fix\":null}"
    if [ -z "$out" ]; then out="$item"; else out="$out,$item"; fi
    code=1
  fi
done
printf '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked %s files in: 1ms\n' "$checked" >&2
echo "[$out]"
exit $code
