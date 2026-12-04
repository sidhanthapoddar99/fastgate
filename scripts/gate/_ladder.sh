#!/usr/bin/env bash
# Execute the selected floor and collect verdicts in the parent before recording passes.

gate_unused_lane() {
  local marker=$1
  [[ -n $marker ]] || return 0
  # Booking proof can withhold slots without changing a rung's verdict.
  ( fg_lane_run "$marker" true ) || warn "could not release the unused lane's capacity"
}

gate_exec_worker() {
  local rung=$1
  shift
  if [[ $rung == test && $# != 0 ]]; then
    bash "$CTL_ROOT/scripts/test/test.sh" "$@"
  else
    fg_lane_run "${FG_CTL_LANE_MARKER:-}" bash "$CTL_ROOT/scripts/gate/$rung.sh" "$@"
  fi
}

gate_run_typecheck() {
  local -a GATE_SELECTED=() pending=()
  local row name dir ecosystem covered=0 credit=0
  gate_target_select typecheck "$@"
  if [[ -s $FG_BATCH_DIR/clippy ]] && gate_clippy_covers_types; then credit=1; fi
  for row in "${GATE_SELECTED[@]}"; do
    read -r name dir ecosystem <<< "$row"
    if (( credit )) && [[ $ecosystem == rust ]] &&
       grep -Fxq -- "$name" "$FG_BATCH_DIR/clippy"; then
      step "typecheck $dir (covered by successful Clippy --workspace --all-targets in this gate)"
      covered=$(( covered + 1 ))
    else
      pending+=("$name")
    fi
  done
  if (( covered == 0 )); then gate_exec_worker typecheck "$@"
  elif (( ${#pending[@]} > 0 )); then gate_exec_worker typecheck "${pending[@]}"
  else
    gate_unused_lane "${FG_CTL_LANE_MARKER:-}"
    ok "gate typecheck green — $covered target(s) checked by Clippy"
  fi
}

gate_clippy_covers_types() {
  local rc=0
  local -a roots=(apps/fastgate tools/parity)
  [[ ! -d vendor ]] || roots+=(vendor)
  # Clippy defines cfg(clippy). Run Cargo's own typecheck if that difference
  # might affect which code was checked, or the scan is unavailable.
  rg --no-config -UPq --hidden --glob '*.rs' --glob '!**/target/**' \
    '\bcfg(?:_attr)?!?\s*\([^]]*\bclippy\b(?!\s*::)' \
    "${roots[@]}" 2>/dev/null || rc=$?
  (( rc == 1 ))
}

gate_run_rung() {
  local rung=$1
  local -a targets=()
  if [[ ${RUNG_PLAN[$rung]} != full ]]; then read -r -a targets <<< "${RUNG_PLAN[$rung]}"; fi
  case $rung in
    lint) FG_GATE_RECORD_CLIPPY=1 gate_exec_worker lint "${targets[@]}" 3>"$FG_BATCH_DIR/clippy" ;;
    typecheck) gate_run_typecheck "${targets[@]}" ;;
    *) gate_exec_worker "$rung" "${targets[@]}" ;;
  esac
}

rung_receipt() { printf 'rung-%s-%s\n' "$1" "$(printf '%s' "${RUNG_PLAN[$1]}" | sha256sum | cut -c1-12)"; }

gate_rung_needed() {
  local rung=$1 receipt
  [[ -n ${RUNG_PLAN[$rung]} ]] || return 1
  if (( RECEIPT && ! RERUN )) && receipt=$(gate_receipt_find "$(rung_receipt "$rung")"); then
    ok "gate $rung: already green on this tree — $(<"$receipt") — not run again"
    ran+=("$rung (already green)")
    return 1
  fi
  gate_require_file "scripts/gate/$rung.sh" "the gate worker for '$rung'"
}

gate_rung_section() {
  local i=$1 rung=${RUNGS[$1]} label=""
  [[ ${RUNG_PLAN[$rung]} == full ]] || label=" — ${RUNG_PLAN[$rung]}"
  section "gate $rung  (rung $(( i + 1 )) of ${#RUNGS[@]})$label"
}

gate_rung_result() {
  local rung=$1 rc=$2 took=$3 label=""
  [[ ${FG_LANDING_TIMINGS:-} != 1 ]] || say "fastgate-rung-ms $rung $(( took * 1000 ))"
  case $rc in
    0)
      ok "gate $rung green — ${took}s"
      green_rungs[$rung]=$took
      [[ ${RUNG_PLAN[$rung]} == full ]] || label=" (${RUNG_PLAN[$rung]})"
      ran+=("$rung$label") ;;
    3)
      err "gate $rung could NOT RUN all of its checks (exit 3, named above)"
      not_run+=("$rung") ;;
    *)
      err "gate $rung is RED (exit $rc)"
      (( ladder_rc != 0 )) || ladder_rc=$rc ;;
  esac
}

gate_run_serial() {
  local i rung rc started
  local FG_CTL_WORKER_THREADS="" FG_CTL_WORKER_MEMORY=""
  if fg_gate_limits; then
    export FG_CTL_WORKER_THREADS=$FG_GATE_THREADS
    export FG_CTL_WORKER_MEMORY
    FG_CTL_WORKER_MEMORY=$(fg_gate_serial_memory)
  fi
  for i in "${!RUNGS[@]}"; do
    rung=${RUNGS[$i]}
    gate_rung_needed "$rung" || continue
    if [[ $FG_GATE_ROUTE == legacy ]]; then gate_lock_step "$rung"; fi
    gate_rung_section "$i"
    rc=0 started=$SECONDS
    if (( QUIET )); then
      gate_run_rung "$rung" > "$FG_BATCH_DIR/$rung.log" 2>&1 || rc=$?
      gate_report_capture "$FG_BATCH_DIR/$rung.log" "$rc"
    else gate_run_rung "$rung" || rc=$?; fi
    gate_rung_result "$rung" "$rc" "$(( SECONDS - started ))"
    if (( ladder_rc != 0 )) && [[ ${CTL_MERGE:-} != 1 || $ladder_rc == 130 ]]; then
      gate_unreached "$i"
      break
    fi
  done
}

gate_unreached() {
  local -a left=("${RUNGS[@]:$(( $1 + 1 ))}") skipped=()
  (( ${#left[@]} == 0 )) || err "NOT RUN, so nothing is known about them: ${left[*]}"
  mapfile -t skipped < <(skipped_parts)
  (( ${#skipped[@]} == 0 )) || err "skipped before the run, not reached by the changes: ${skipped[*]}"
}

gate_start_rung() {
  local rung=$1
  case $rung in
    test) FG_CTL_WORKER_THREADS=$TEST_LANE_THREADS FG_CTL_WORKER_MEMORY=$TEST_LANE_MEMORY \
            FG_CTL_LADDER_DIR=$FG_BATCH_DIR FG_CTL_LADDER_THREADS=$FG_GATE_THREADS \
            fg_batch_start "$rung" gate_run_rung "$rung" ;;
    check) FG_CTL_LANE_MARKER="$FG_BATCH_DIR/$rung.retired" \
             fg_batch_start "$rung" gate_run_rung "$rung" ;;
    *) FG_CTL_WORKER_THREADS=$STATIC_LANE_THREADS FG_CTL_WORKER_MEMORY=$STATIC_LANE_MEMORY \
         FG_CTL_LANE_MARKER="$FG_BATCH_DIR/$rung.retired" \
         fg_batch_start "$rung" gate_run_rung "$rung" ;;
  esac
}

gate_run_parallel() {
  local i rung
  local -a scheduled=()
  for i in "${!RUNGS[@]}"; do
    rung=${RUNGS[$i]}
    if ! gate_rung_needed "$rung"; then
      if [[ $rung != test ]]; then gate_unused_lane "$FG_BATCH_DIR/$rung.retired"; fi
      continue
    fi
    scheduled+=("$i")
    [[ $rung == typecheck ]] || gate_start_rung "$rung"
  done
  if [[ $FG_GATE_ROUTE == legacy ]]; then gate_lock_step "${RUNGS[*]} (parallel)"; fi
  for i in "${scheduled[@]}"; do
    rung=${RUNGS[$i]}
    if [[ $rung == test && -f $FG_BATCH_DIR/lint.retired && -f $FG_BATCH_DIR/typecheck.retired ]]; then
      fg_lane_retired "$FG_BATCH_DIR/static.retired"
    fi
    # Wait for lint's proof before deciding which typecheck commands are needed.
    [[ $rung != typecheck ]] || gate_start_rung "$rung"
    gate_rung_section "$i"
    fg_batch_collect "$rung" "$QUIET"
    gate_rung_result "$rung" "$FG_BATCH_RC" "$FG_BATCH_TOOK"
  done
}

gate_save_rung_receipts() {
  local rung
  (( RECEIPT )) && [[ $(gate_work_tree 2>/dev/null) == "$GATE_RECEIPT_TREE" ]] || return 0
  for rung in "${!green_rungs[@]}"; do
    gate_receipt_write "$(rung_receipt "$rung")" "${green_rungs[$rung]}s" "$receipt_staging" || true
  done
}
