#!/bin/sh
# A stand-in for oxlint 1.95: an error for each `.ts` file holding `bad`, a warning for each
# holding `warn`, the file count oxlint reports, and --deny-warnings and --max-warnings=N as
# oxlint applies them to the whole run.
printf 'argv: %s\n' "$*" >> calls.log
if [ "$1" = "--version" ]; then echo "Version: 1.95.0"; exit 0; fi
list=0 print=0 max="" paths="" next=""
if [ -f .oxlintrc.json ]; then
  max=$(sed -n 's/.*"maxWarnings":[[:space:]]*\([0-9][0-9]*\).*/\1/p' .oxlintrc.json)
fi
for a in "$@"; do
  case "$next" in skip) next=""; continue ;; esac
  case "$a" in
    --debug=files) list=1 ;;
    --print-config) print=1 ;;
    --deny-warnings) max=0 ;;
    --max-warnings=*) max=${a#--max-warnings=} ;;
    -f|--threads) next=skip ;;
    -*) ;;
    *) paths="$paths $a" ;;
  esac
done
if [ "$print" = 1 ]; then
  if [ -n "$max" ]; then printf '{"rules":{},"options":{"maxWarnings":%s}}\n' "$max"; else echo '{"rules":{}}'; fi
  exit 0
fi
[ -z "$paths" ] && paths="."
files=$(for p in $paths; do
  if [ -d "$p" ]; then find "$p" -type f -name '*.ts'; elif [ -e "$p" ]; then echo "$p"; fi
done | sed 's|^\./||' | sort)
if [ $list = 1 ]; then for f in $files; do echo "$f"; done; exit 0; fi
out="" errors=0 warnings=0 n=0
fixture_lint() {
  [ "${fixture_recorded:-}" = 1 ] || return 1
  if grep -Fqs '"jsPlugins"' .oxlintrc.json && grep -Fqs "'reject'" generated/plugin.cjs; then
    return 0
  fi
  if grep -Fqs "noDebugger: 'error'" oxlint.config.mts ||
    { grep -Fqs '"./config/lint.rules"' .oxlintrc.json &&
      grep -Fqs '"./policy.json"' config/lint.rules &&
      grep -Fqs '"no-debugger":"error"' config/policy.json; }; then
    grep -Fq 'debugger;' "$1"
  else
    return 1
  fi
}
add() {
  item="{\"message\":\"m\",\"code\":\"eslint(x)\",\"severity\":\"$1\",\"filename\":\"$2\",\"labels\":[{\"span\":{\"line\":1,\"column\":1}}]}"
  if [ -z "$out" ]; then out="$item"; else out="$out,$item"; fi
}
for f in $files; do
  n=$((n + 1))
  if grep -q bad "$f" || fixture_lint "$f"; then add error "$f"; errors=$((errors + 1)); fi
  if grep -q warn "$f"; then add warning "$f"; warnings=$((warnings + 1)); fi
done
echo "{\"diagnostics\":[$out],\"number_of_files\":$n}"
[ $errors -gt 0 ] && exit 1
[ -n "$max" ] && [ $warnings -gt "$max" ] && exit 1
exit 0
