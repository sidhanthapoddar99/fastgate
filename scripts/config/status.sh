#!/usr/bin/env bash
# config/status.sh — `ctl status`. Config doctor: env schema, toolchain, docker and deps.
# Read-only — never dies on a missing env file (diagnosing that is the point); reports issues and
# exits non-zero.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"

usage() { print_help "status" "Config doctor: env, toolchain, docker, deps." \
  'status [-h]' \
"Options
  -h, --help      show this help" \
"Read-only. Fix .env with \`ctl setup env\` and installs with \`ctl setup\`; fix rule breaches with \`ctl check\`."; }

is_help "${1:-}" && { usage; exit 0; }
load_env_soft         # soft, non-clobbering load of the root .env file — status must never die
rc=0
resolve_storage_dirs || rc=1
LOG_INDENT="  "       # nest every section's lines under its ▸ header

step "env files"
for f in "${ENV_FILES[@]}"; do
  if [[ -f $f ]]; then ok "$f present"; else warn "$f missing (ctl setup env copies $f.template)"; rc=1; fi
done
check_env_schema || rc=1

step "runtimes"
activate_tools || rc=1
if command -v mise >/dev/null 2>&1; then
  ok "mise — $(tool_version mise)"
  mise current 2>/dev/null | sed "s/^/    /" || true
else
  err "mise — missing (install mise, then \`mise install\`)"; rc=1
fi
for t in uv bun cargo go uvenv; do                        # stack-dependent — informational
  if command -v "$t" >/dev/null 2>&1; then ok "$t — $(tool_version "$t")"
  else printf '  %s%s — not installed%s\n' "$C_DIM" "$t" "$C_RESET"; fi
done

step "docker"
case "$(docker_state)" in
  ok)         ok "engine running — compose $(docker compose version --short 2>/dev/null || echo '?')" ;;
  missing)    warn "docker not installed (needed for the test PostgreSQL that fastgate starts)" ;;
  stopped)    warn "docker installed but the engine is not running — start it (systemctl start docker · Docker Desktop)" ;;
  no-compose) warn "docker compose plugin missing (docker-compose-plugin ≥ 2.24)" ;;
esac
printf '  %s%-9s%s %s\n' "$C_DIM" "project"  "$C_RESET" "${COMPOSE_PROJECT_NAME:-$(basename "$CTL_ROOT")}"
printf '  %s%-9s%s %s\n' "$C_DIM" "base dir" "$C_RESET" "${BASE_DIR-<unresolved>}"
printf '  %s%-9s%s %s\n' "$C_DIM" "data dir" "$C_RESET" "${DATA_DIR-<unresolved>}"
printf '  %s%-9s%s %s\n' "$C_DIM" "logs dir" "$C_RESET" "${LOGS_DIR-<unresolved>}"
printf '  %s%-9s%s %s\n' "$C_DIM" "backup dir" "$C_RESET" "${BACKUP_DIR-<unresolved>}"

step "deps (run \`ctl setup\` if missing)"
for d in fastgate/ apps/*/ apps/packages/*/ apps/database/postgres/; do
  n="${d#apps/}"; n="${n%/}"
  [[ -f "$d/pyproject.toml" ]] && { [[ -d "$d/.venv" ]]         && ok "$n .venv"         || warn "$n .venv missing"; }
  [[ -f "$d/package.json" ]]   && { [[ -d "$d/node_modules" ]]  && ok "$n node_modules"  || warn "$n node_modules missing"; }
  [[ -f "$d/Cargo.toml" ]]     && { [[ -d "$d/target" ]]        && ok "$n target/"       || warn "$n not built yet (cargo build)"; }
done

LOG_INDENT=""; hr
(( rc == 0 )) && ok "ready" || warn "issues above — fix and re-run"
exit $rc
