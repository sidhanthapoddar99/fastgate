#!/bin/sh
# A stand-in for bun check 1.5: it records its arguments and prints what the files beside it say:
# `diag` its errors, `summary` its summary, `code` its exit code, `inventory` its program. It keeps state as Bun does: in
# the file `--tsBuildInfoFile` names, with `--incremental` or when the tsconfig asks for state, and
# beside the tsconfig when it names none.
printf 'argv: %s\n' "$*" >> calls.log
if [ "$1" = "--version" ]; then cat version 2>/dev/null || echo "1.5.0"; exit 0; fi
state=""; incremental=""; listing=""; previous=""
for word in "$@"; do
  [ "$previous" = "--tsBuildInfoFile" ] && state="$word"
  [ "$word" = "--incremental" ] && incremental=1
  [ "$word" = "--listFilesOnly" ] && listing=1
  previous="$word"
done
grep -q '"incremental"' tsconfig.json 2>/dev/null && incremental=1
if [ -n "$listing" ]; then
  echo "bundled:///libs/lib.es5.d.ts"
  if [ -f inventory ]; then sed "s|^|$(pwd)/|" inventory; else echo "$(pwd)/a.ts"; fi
  echo "✓ No type errors in 0 files [1.00ms]" >&2
  exit 0
fi
if [ -n "$incremental" ]; then
  kept="${state:-tsconfig}.bun-check.tsbuildinfo"
  [ -f "$kept" ] && echo "found-state" >> calls.log
  echo state > "$kept"
fi
cat diag 2>/dev/null
echo "bundled:///libs/lib.es5.d.ts"
if [ -f inventory ]; then sed "s|^|$(pwd)/|" inventory; else echo "$(pwd)/a.ts"; fi
if [ -f summary ]; then cat summary >&2; else echo "✓ No type errors in 1 file [1.00ms]" >&2; fi
exit "$(cat code 2>/dev/null || echo 0)"
