#!/bin/sh
# A stand-in for mypy 2.4: `state` set to `syntax` reports a syntax error and exits 2, as mypy does
# for a blocking error; otherwise a clean run.
if [ "$1" = "--version" ]; then echo "mypy 2.4.1 (compiled: yes)"; exit 0; fi
printf 'argv: %s\n' "$*" >> calls.log
if [ -f pkg/a.py ]; then
  printf '%s\n' "LOG:  Found source:           BuildSource(path='pkg/a.py', module='a', has_text=False, base_dir='pkg', followed=False)" >&2
elif [ -f ./-x.py ]; then
  printf '%s\n' "LOG:  Found source:           BuildSource(path='./-x.py', module='x', has_text=False, base_dir='.', followed=False)" >&2
fi
if [ "$(cat state 2>/dev/null)" = syntax ]; then
  echo '{"file": "pkg/a.py", "line": 1, "column": 6, "message": "Expected a parameter", "hint": null, "code": "syntax", "severity": "error"}'
  echo "LOG:  Build finished in 0.001 seconds with 0 modules, and 1 errors" >&2
  exit 2
fi
echo "LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors" >&2
echo
exit 0
