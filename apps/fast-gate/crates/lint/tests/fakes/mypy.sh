#!/bin/sh
# A stand-in for mypy 2.4: `state` set to `syntax` reports a syntax error and exits 2, as mypy does
# for a blocking error; otherwise a clean run.
if [ "$1" = "--version" ]; then echo "mypy 2.4.1 (compiled: yes)"; exit 0; fi
printf 'argv: %s\n' "$*" >> calls.log
if [ "$(cat state 2>/dev/null)" = syntax ]; then
  echo '{"file": "pkg/a.py", "line": 1, "column": 6, "message": "Expected a parameter", "hint": null, "code": "syntax", "severity": "error"}'
  exit 2
fi
echo
exit 0
