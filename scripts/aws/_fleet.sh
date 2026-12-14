#!/usr/bin/env bash
# scripts/aws/_fleet.sh — what `ctl aws fleet` does for one of its servers. SOURCE it after _server.sh.
#
# Each server runs in a subshell of its own, so one that fails stops no other. Nothing about progress is
# saved here: the pulled results and the server's own state say what is finished and what still runs, so
# the same command can go on after any stop. The caller sets FLEET, SHA, LABEL, PROGRAM and JOBS.
here="$CTL_ROOT/scripts/aws"
dry=()

tell() { local line; line="$(date -u +%H:%M) $SERVER: $*"; say "$line"; say "$line" >&4; }   # 4: the fleet's own output

# finished <kind> <label> <plan file> — whether a pulled run of this job ended by itself; sets FOUND to it.
finished() {
  local run pattern="????????T??????Z-$2"
  [[ $1 == plan ]] || pattern="script-$2"
  FOUND=''
  for run in "$OUT"/*/$pattern; do
    [[ $(tail -n 1 "$run/results/progress.jsonl" 2>/dev/null) == *'"event": "done"'* ]] || continue
    # A plan that was edited since then is another plan.
    [[ $1 == script ]] || cmp -s "$3" "$run/plan.json" || continue
    FOUND="$run"; return 0
  done
  return 1
}

# wait_for_run — until no plan or script runs there. It copies the results every 10 minutes and at the
# end. Only an answer ends the wait, because a failed ssh is a network blip; 1 when the server is gone.
wait_for_run() {
  local answer word rows round=0
  while :; do
    if answer=$(value 'done dryrun' "${SSH[@]}" '[ ! -f inputs/lab.sh ] || bash inputs/lab.sh state'); then
      read -r word _ <<< "$answer" || true
      [[ $word == running ]] || break
    elif rows=$(servers pending,running "$INSTANCE") && [[ -z $rows ]]; then
      err "$INSTANCE does not run any more"; return 1
    fi
    round=$(( round + 1 ))
    (( round % 10 )) || pull_results "$OUT/$INSTANCE" || true
    sleep "$(( POLL * 4 ))"
  done
  for round in {1..10}; do
    ! pull_results "$OUT/$INSTANCE" || return 0
    sleep "$(( POLL * 4 ))"
  done
}

# locate — load this fleet's server of this name; a few tries, because a server nobody finds still costs money.
locate() {
  local rows
  (( ! DRY )) || { find_server "$SERVER"; return; }
  for _ in {1..10}; do
    if rows=$(servers pending,running "$SERVER") && [[ -n $rows && $rows != *$'\n'* ]]; then load_server "$rows"; return; fi
    sleep "$POLL"
  done
  return 1
}

has_program() { [[ -f $PROGRAM/fastgate && $(head -n 1 "$PROGRAM/build.txt" 2>/dev/null) == "$LABEL" ]]; }

# offer_program — copy the fastgate that this server built, for the others. build.txt comes last, because
# it says that the program beside it is whole.
offer_program() {
  local new="$PROGRAM/.new-$SERVER"
  mkdir -p "$new"
  { fetch .local/bin/fastgate "$new/fastgate" && fetch fastgate-lab/bench/build.txt "$new/build.txt"; } || return 1
  (( ! DRY )) || return 0
  [[ $(head -n 1 "$new/build.txt") == "$LABEL" ]] || return 1
  [[ $(sha256sum < "$new/fastgate" | cut -d ' ' -f 1) == "$(sed -n 3p "$new/build.txt" | cut -d ' ' -f 1)" ]] || return 1
  mv "$new/fastgate" "$PROGRAM/fastgate" && mv "$new/build.txt" "$PROGRAM/build.txt"
}

# prepare — put this fleet's fastgate and scripts on the server, unless they are there. Every server has
# the same image and the same machine type, so the first one builds and the others take its program; one
# builds its own when the first one could not.
prepare() {
  local there try with=() repos
  there=$(value '' "${SSH[@]}" 'cat fastgate-lab/bench/build.txt 2>/dev/null | head -n 1') || true
  if [[ $there == "$LABEL" ]]; then tell "fastgate $LABEL is there already"
  else
    if [[ $SERVER != "$BUILDER" ]] && (( ! DRY )); then
      for _ in {1..160}; do
        if has_program || [[ -e $PROGRAM/tried ]]; then break; fi
        sleep "$POLL"
      done
    fi
    if has_program || { (( DRY )) && [[ $SERVER != "$BUILDER" ]]; }; then with=(--program "$PROGRAM"); fi
    # A project that is not public goes only to the server that measures it.
    repos=$(jobs_of "$SERVER" | awk -F '\t' '$3 == "plan" { print $6 }' | xargs -r -d '\n' jq -r '.[].repo' | sort -u | paste -sd, -) || return 1
    for try in 1 2 3; do      # a push is long, so a network blip in it is likely
      if bash "$here/push.sh" --commit "$SHA" --name "$INSTANCE" --sources "${repos:-none}" "${with[@]}" "${dry[@]}"; then break; fi
      [[ $SERVER != "$BUILDER" ]] || : > "$PROGRAM/tried"     # the others need not wait for the next try
      (( try < 3 )) || return 1
      sleep "$(( POLL * 8 ))"
    done
    if (( ${#with[@]} )); then tell "has the fastgate $LABEL of $BUILDER"; else tell "built fastgate $LABEL"; fi
  fi
  has_program || offer_program || warn "the program could not be copied here; the others build their own"
}

# start_job <kind> <label> <plan file> <quoted words> — a few tries: the run before may still be ending what it
# started, and an ssh may break. A break after the start does no harm, because the server is busy then. The
# caller looks at what runs and what finished, so nothing is returned.
start_job() {
  local try
  tell "starts $2"
  for try in {1..5}; do
    if lab idle; then
      if [[ $1 == plan ]]; then ! bash "$here/run.sh" "$3" --name "$INSTANCE" "${dry[@]}" || return 0
      else ! lab script "$2" "$4" || return 0; fi
    fi
    (( try == 5 )) || sleep "$POLL"
  done
}

# review <label> <run folder> — say what a finished plan could not measure. It stays finished.
review() {
  local troubles
  troubles=$(grep -cE '"event": "(setup-failed|scenario-failed|sample-skipped|tool-dropped|metrics-unreadable|tree-changed)"' \
    "$2/results/progress.jsonl") || true
  python3 -I "$BENCH_DIR/check-sample.py" --results "$2/results" --csv "$2/check.csv" > "$2/check.txt" 2>&1 \
    || troubles="${troubles:-0}, and flagged samples in $2/check.txt"
  if [[ ${troubles:-0} == 0 ]]; then tell "finished $1"; else tell "finished $1, with troubles in its progress.jsonl: $troubles"; fi
}

work() {
  local row kind label file words bad=0
  wait_for_run || return 1      # a job that was started before this command was
  prepare || { tell "FAILED: fastgate is not on the server"; return 1; }
  while IFS=$'\t' read -r -u 5 _ _ kind label words file; do
    if finished "$kind" "$label" "$file"; then tell "$label was finished before"; continue; fi
    start_job "$kind" "$label" "$file" "$words"
    wait_for_run || { tell "FAILED: the server ended during $label"; return 1; }
    (( ! DRY )) || continue
    if ! finished "$kind" "$label" "$file"; then bad=1; tell "FAILED: $label did not finish"
    elif [[ $kind == plan ]]; then review "$label" "$FOUND"
    else tell "finished $label"; fi
  done 5< <(jobs_of "$SERVER")
  return "$bad"
}

# end_server — copy everything, then end it. Never by force: results that did not arrive are worth more
# than the hours the server has left, and it ends by itself after them.
end_server() {
  local rows
  for _ in {1..10}; do
    if bash "$here/down.sh" --name "$INSTANCE" --to "$OUT/$INSTANCE" "${dry[@]}"; then
      tell "ended $INSTANCE after $(clock "$(age)"), about \$$(cost_of "$(age)") and its disk"; return 0
    fi
    if rows=$(servers pending,running "$INSTANCE") && [[ -z $rows ]]; then
      tell "FAILED: $INSTANCE does not run, but its end is not proved: look at it by hand"; return 1
    fi
    sleep "$(( POLL * 4 ))"
  done
  tell "FAILED: $INSTANCE still runs, because its results are not all here. Start this fleet again, or copy them" \
    "by hand; it ends by itself at $(date -u -d "$LAUNCHED + $LIMIT hours" '+%F %H:%M UTC')"
  return 1
}

# serve <server> — this server's whole way, or the rest of it.
serve() {
  local rows hours bad=0
  SERVER="$1" OUT="$FLEET/$1"
  mkdir -p "$OUT"
  [[ $SERVER != "$BUILDER" ]] || trap ': > "$PROGRAM/tried"' EXIT
  rows=$(servers pending,running "$SERVER") || { tell "FAILED: AWS did not answer"; return 1; }
  if [[ -n $rows ]]; then
    locate || { tell "FAILED: no one server has this name"; return 1; }
    # Only a server that this fleet started is ended here, whatever its name is.
    [[ -d $OUT/$INSTANCE ]] || { tell "FAILED: $INSTANCE has this name and is not of this fleet; it is left alone"; return 1; }
    tell "goes on with $INSTANCE"
  elif ! left "$SERVER"; then tell "everything was finished before"; return 0
  else
    hours=$(jobs_of "$SERVER" | head -n 1 | cut -f 2)
    bash "$here/up.sh" --name "$SERVER" --hours "$hours" "${dry[@]}" || { tell "FAILED: it did not start"; return 1; }
    locate || { tell "FAILED: it started, but AWS does not show it; look with ctl aws status"; return 1; }
    try mkdir -p "$OUT/$INSTANCE"
    tell "started $INSTANCE, which ends by itself after $hours hours"
  fi
  work || bad=1
  [[ $SERVER != "$BUILDER" ]] || : > "$PROGRAM/tried"
  (( ! bad )) || bash "$here/stop.sh" --name "$INSTANCE" "${dry[@]}" || true
  end_server || bad=1
  return "$bad"
}
