#!/usr/bin/env bash
# Collect parity case and doctest evidence inside the shared postsubmit grant.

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
