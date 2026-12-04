#!/usr/bin/env bash
# All postsubmit suites share one CTL grant and write evidence separately.

fg_postsubmit_select() {
  local requested=$1 inventory=$2 selected=$3
  jq -ce --slurpfile wanted "$requested" '
    . as $list | .["rust-suites"] | to_entries | map(.value) as $suites
    | if ($suites | any(.status != "listed" or (.testcases | type) != "object" or
                       (.["binary-id"] | type) != "string"))
         or ($suites | map(.["binary-id"]) | length != (unique | length))
         or ([$suites[].testcases | length] | add // 0) != $list["test-count"]
      then error("invalid Nextest inventory") else . end
    | [$wanted[0][] as $id
        | select($suites | any(.["binary-id"] == $id.binary and (.testcases | has($id.case))))
        | $id]
  ' "$inventory" > "$selected"
}

fg_postsubmit_nextest() {
  local suite=$1 dir=$FG_LANDING_POSTSUBMIT_DIR filter code=0
  shift
  local -a common=(--locked --offline --user-config-file none --ignore-default-filter
    --profile fastgate-postsubmit --tool-config-file "fastgate-postsubmit:$dir/$suite.toml" "$@")
  local -a selection=()
  if [[ -f $dir/$suite.request.json ]]; then
    cargo-nextest nextest list --message-format json "${common[@]}" > "$dir/$suite.inventory.json" || return 3
    fg_postsubmit_select "$dir/$suite.request.json" "$dir/$suite.inventory.json" "$dir/$suite.selected.json" || return 3
    filter=$(jq -er 'map(.expression) | join(" | ")' "$dir/$suite.selected.json") || return 3
    [[ -n $filter ]] || return 0
    selection=(-E "$filter")
  fi
  cargo-nextest nextest run "${common[@]}" "${selection[@]}" --retries 0 --no-fail-fast \
    --no-input-handler --no-tests fail --test-threads "$RUST_TEST_THREADS" || code=$?
  case $code in
    0) return 0 ;;
    100) return 1 ;;
    *) return 3 ;;
  esac
}

fg_postsubmit_aggregate() {
  local name=$1 red_code=$2 summary=$3 code=0 verdict=3
  local output="$FG_LANDING_POSTSUBMIT_DIR/$name.out"
  shift 3
  "$@" > "$output" 2>&1 || code=$?
  cat -- "$output" || return 3
  if (( code == 0 )); then
    verdict=0
  elif (( code == red_code )) && grep -Eq -- "$summary" "$output"; then
    verdict=1
  fi
  printf '%s\n' "$verdict" > "$FG_LANDING_POSTSUBMIT_DIR/$name.exit" || return 3
  return "$verdict"
}

fg_postsubmit_doctests() {
  local name=$1
  shift
  fg_postsubmit_aggregate "$name" 101 '^test result: FAILED\. [0-9]+ passed; [1-9][0-9]* failed;' \
    cargo test --locked --offline --color never --doc --no-fail-fast "$@" \
    -- --nocapture --test-threads "$RUST_TEST_THREADS"
}

fg_postsubmit_main() {
  [[ -n ${FG_CTL_QUEUE_SESSION:-} && -n ${RUST_TEST_THREADS:-} ]] || return 3
  command -v cargo-nextest >/dev/null && command -v jq >/dev/null || return 3
  local mode=$1 dir=$FG_LANDING_POSTSUBMIT_DIR cli=0 docs=0 wrappers=0 parity=0
  if [[ $mode == full || -f $dir/cli.request.json ]]; then
    (cd apps/fastgate && fg_postsubmit_nextest cli --workspace) || cli=$?
    printf '%s\n' "$cli" > "$dir/cli.exit" || return 3
  fi
  if [[ $mode == full ]]; then
    (cd apps/fastgate && fg_postsubmit_doctests workspace-docs --workspace) || docs=$?
    fg_postsubmit_aggregate wrappers 1 '^[[:space:]]*[1-9][0-9]* fail[[:space:]]*$' \
      bash scripts/test/gate-queue.sh || wrappers=$?
  fi
  if [[ $mode == full || -f $dir/parity.request.json ]]; then
    bash "$dir/parity.sh" || parity=$?
    if [[ ! -f $dir/parity.exit ]]; then
      printf '%s\n' "$parity" > "$dir/parity.exit" || return 3
    fi
  fi
  if (( cli > 1 || docs > 1 || wrappers > 1 || parity > 1 )); then return 3; fi
  if (( cli == 1 || docs == 1 || wrappers == 1 || parity == 1 )); then return 1; fi
}
