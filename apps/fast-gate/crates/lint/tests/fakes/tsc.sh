#!/bin/sh
# A stand-in for tsc 7: a clean run that records its arguments.
if [ "$1" = "--version" ]; then echo "Version 7.0.2"; exit 0; fi
printf 'argv: %s\n' "$*" >> calls.log
case "$*" in *--listFiles*) echo "$(pwd)/a.ts" ;; esac
exit 0
