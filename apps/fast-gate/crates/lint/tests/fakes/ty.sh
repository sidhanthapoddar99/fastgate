test "${TY_UV:-}" = off || exit 9
test -z "${TY_LOG+x}${TY_LOG_PROFILE+x}${TY_CONFIG_FILE+x}${RAYON_NUM_THREADS+x}" || exit 9
if [ "$1" = "--version" ]; then echo 'ty 1.0.0'; exit 0; fi
case "$*" in
  'check --output-format sarif --no-progress --color never -vv --error-on-warning pkg'| \
  'check --output-format sarif --no-progress --color never -vv --error-on-warning pkg/a.py pkg/b.py') ;;
  *) exit 9 ;;
esac
test "${TY_MAX_PARALLELISM:-0}" -gt 0 || exit 9

log() { printf '2026-01-01 12:00:00.000 %s\n' "$*" >&2; }
log 'INFO Indexed 1 file(s) in 0.001s'
if ! grep -q incomplete pkg/a.py; then
  log "DEBUG Checking file '$PWD/pkg/a.py'"
  log 'DEBUG Checking all files took 0.001s'
fi
error=''
if grep -q config-warning pkg/a.py; then
  error=$(printf '{"ruleId":"unknown-rule","level":"warning","message":{"text":"Unknown rule"},"locations":[{"physicalLocation":{"artifactLocation":{"uri":"file://%s/ty.toml"},"region":{"startLine":2,"startColumn":1}}}]}' "$PWD")
elif grep -q broken pkg/a.py; then
  error=$(printf '{"ruleId":"invalid-assignment","level":"error","message":{"text":"expected int"},"locations":[{"physicalLocation":{"artifactLocation":{"uri":"file://%s/pkg/a.py"},"region":{"startLine":1,"startColumn":10}}}]}' "$PWD")
fi
printf '{"version":"2.1.0","runs":[{"tool":{"driver":{"name":"ty"}},"results":[%s]}]}\n' "$error"
test -z "$error"
