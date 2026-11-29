#!/bin/sh
# A stand-in for oxlint 1.95: an error for each `.ts` file holding `bad`, a warning for each
# holding `warn`, the file count oxlint reports, and --deny-warnings and --max-warnings=N as
# oxlint applies them to the whole run.
if [ "$1" = "--version" ]; then echo "Version: 1.95.0"; exit 0; fi
printf 'argv: %s\n' "$*" >> calls.log
list=0 max="" paths="" next=""
for a in "$@"; do
  case "$next" in skip) next=""; continue ;; esac
  case "$a" in
    --debug=files) list=1 ;;
    --deny-warnings) max=0 ;;
    --max-warnings=*) max=${a#--max-warnings=} ;;
    -f|--threads) next=skip ;;
    -*) ;;
    *) paths="$paths $a" ;;
  esac
done
[ -z "$paths" ] && paths="."
files=$(for p in $paths; do
  if [ -d "$p" ]; then find "$p" -type f -name '*.ts'; elif [ -e "$p" ]; then echo "$p"; fi
done | sed 's|^\./||' | sort)
if [ $list = 1 ]; then for f in $files; do echo "$f"; done; exit 0; fi
out="" errors=0 warnings=0 n=0
add() {
  item="{\"message\":\"m\",\"code\":\"eslint(x)\",\"severity\":\"$1\",\"filename\":\"$2\",\"labels\":[{\"span\":{\"line\":1,\"column\":1}}]}"
  if [ -z "$out" ]; then out="$item"; else out="$out,$item"; fi
}
for f in $files; do
  n=$((n + 1))
  if grep -q bad "$f"; then add error "$f"; errors=$((errors + 1)); fi
  if grep -q warn "$f"; then add warning "$f"; warnings=$((warnings + 1)); fi
done
echo "{\"diagnostics\":[$out],\"number_of_files\":$n}"
[ $errors -gt 0 ] && exit 1
[ -n "$max" ] && [ $warnings -gt "$max" ] && exit 1
exit 0
