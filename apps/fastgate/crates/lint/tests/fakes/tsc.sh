#!/bin/sh
# A stand-in for tsc 7: a clean run that records its arguments.
printf 'argv: %s\n' "$*" >> calls.log
if [ "$1" = "--version" ]; then echo "Version 7.0.2"; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
case "$*" in *--listFiles*) echo "$(pwd)/a.ts" ;; esac
exit 0
