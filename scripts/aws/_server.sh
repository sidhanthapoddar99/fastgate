#!/usr/bin/env bash
# scripts/aws/_server.sh — what every `ctl aws` worker shares. SOURCE it after _lib.sh.
#
# The server is found by its tag, never from a saved file, so every checkout sees the same one and a
# command can never reach a machine that is not tagged project=fastgate. DRY=1 prints each command and
# runs none: no call to AWS and no ssh.
BENCH_DIR="$CTL_ROOT/scripts/bench"
source "$BENCH_DIR/workspace.sh"
source "$BENCH_DIR/_projects.sh"

TAG=fastgate                    # the value of the `project` tag on everything these commands make
INSTANCE_TYPE=m7a.2xlarge       # 8 real cores at a fixed speed: a burstable type drifts under a long load
HOURLY_USD=0.464                # its on-demand price in us-east-1; other regions differ, the disk is extra
MAX_HOURS=24
IMAGE=/aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id
HOST=fastgate-bench             # the ssh alias
POLL="${AWS_POLL_SECONDS:-15}"  # between two looks at something that takes a while
DRY=0
INSTANCE='' ADDRESS='' VOLUMES='' LAUNCHED='' LIMIT='' STATE=''

# ── dry runs ──
show()   { printf '+'; printf ' %q' "$@"; printf '\n'; }
# try: print a command, then run it unless this is a dry run. sh_try: the same for one Bash string.
try()    { show "$@"; (( DRY )) || "$@"; }
sh_try() { printf '+ bash -c %q\n' "$1"; (( DRY )) || bash -o pipefail -c "$1"; }
# value: print a command and give its output; a dry run gives the placeholder in $1 instead. The
# command line goes to fd 3, the script's own stderr, so a caller may capture the command's errors.
exec 3>&2
value()  { local placeholder="$1"; shift; show "$@" >&3; if (( DRY )); then printf '%s\n' "$placeholder"; else "$@"; fi; }

# ── settings ──
aws_setup() {
  local key
  load_env_files
  expand_env_refs || exit 1
  resolve_storage_dirs || exit 1
  for key in BENCH_AWS_PROFILE BENCH_AWS_REGION BENCH_AWS_KEY_NAME BENCH_AWS_KEY_FILE; do
    [[ -z ${!key:-} ]] || continue
    (( DRY )) || die "$key is empty; fill the AWS section of .env"
    printf -v "$key" '<%s>' "$key"
  done
  (( DRY )) || require_tools jq zstd rsync || exit 1
  AWS=(aws --profile "$BENCH_AWS_PROFILE" --region "$BENCH_AWS_REGION")
}

# ── the server ──
# servers <state,…> [<instance id>] — one line per tagged server: id, state, launch time, hours limit,
# address, volumes. The tag is checked twice, by AWS's filter and on what came back.
servers() {
  local filters=("Name=tag:project,Values=$TAG" "Name=instance-state-name,Values=$1") found
  [[ -z ${2:-} ]] || filters+=("Name=instance-id,Values=$2")
  found=$(value '' "${AWS[@]}" ec2 describe-instances --filters "${filters[@]}" --output json) || return 1
  [[ -n $found ]] || return 0
  jq -r --arg tag "$TAG" '.Reservations[].Instances[]
    | (reduce (.Tags // [])[] as $t ({}; .[$t.Key] = $t.Value)) as $tags
    | if $tags.project != $tag then error("\(.InstanceId) does not carry the tag project=\($tag)") else . end
    | [.InstanceId, .State.Name, .LaunchTime, $tags.hours // "-", .PublicIpAddress // "-",
       ([.BlockDeviceMappings[]?.Ebs.VolumeId] | join(",") | if . == "" then "-" else . end)] | @tsv' <<< "$found"
}

# find_server [<instance id>] — load the one running server, and write its ssh config in the log folder.
find_server() {
  local rows
  if (( DRY )); then
    show "${AWS[@]}" ec2 describe-instances --filters "Name=tag:project,Values=$TAG" 'Name=instance-state-name,Values=pending,running'
    rows=$(printf '%s\t' "${1:-i-dryrun}" running "$(date -u +%FT%TZ)" "$MAX_HOURS" 192.0.2.10; echo vol-dryrun)
  else
    rows=$(servers pending,running "${1:-}") || die "refused: AWS did not name one server tagged project=$TAG"
  fi
  [[ -n $rows ]] || die "no ${1:+$1 among the }running server${1:+s} tagged project=$TAG"
  [[ $rows != *$'\n'* ]] || { printf '%s\n' "$rows" >&2; die "more than one server is tagged project=$TAG; name one to ctl aws down"; }
  IFS=$'\t' read -r INSTANCE STATE LAUNCHED LIMIT ADDRESS VOLUMES <<< "$rows"
  write_ssh_config
}

write_ssh_config() {
  SERVER_DIR="$LOGS_DIR/aws/$INSTANCE"
  mkdir -p "$SERVER_DIR"
  printf '%s\n' "Host $HOST" "  HostName $ADDRESS" '  User ubuntu' "  IdentityFile $BENCH_AWS_KEY_FILE" \
    '  IdentitiesOnly yes' '  BatchMode yes' '  StrictHostKeyChecking accept-new' \
    "  UserKnownHostsFile $SERVER_DIR/known_hosts" '  ServerAliveInterval 15' '  ConnectTimeout 10' > "$SERVER_DIR/ssh-config"
  SSH=(ssh -n -F "$SERVER_DIR/ssh-config" "$HOST")
}

# lab <command…> — scripts/bench/lab.sh on the server.
lab()  { try "${SSH[@]}" "bash inputs/lab.sh $*"; }
send() { try scp -q -F "$SERVER_DIR/ssh-config" "$@" "$HOST:inputs/"; }

# ── results ──
# pull_results <folder> — copy every run's results here. It returns 1 instead of exiting, so a caller
# that ends the server can decide what a failed copy means.
pull_results() {
  local names name missing=0 count=0
  mkdir -p "$1"
  try rsync -a --exclude '.env*' -e "ssh -F $SERVER_DIR/ssh-config" "$HOST:fastgate-lab/bench/runs/" "$1/" || return 1
  names=$(value '' "${SSH[@]}" 'cd fastgate-lab/bench/runs && find . -name metrics.json') || return 1
  while IFS= read -r name; do
    [[ -n $name ]] || continue
    count=$(( count + 1 ))
    [[ -f $1/$name ]] || missing=$(( missing + 1 ))
  done <<< "$names"
  (( missing == 0 )) || { err "$missing of $count samples did not arrive in $1"; return 1; }
  ok "$count samples in $1"
}

# ── the end ──
# terminate_server — end INSTANCE and prove that it and its volumes are gone; 1 when that is not proved.
terminate_server() {
  local state volume said bad=0
  step "terminating $INSTANCE"
  try "${AWS[@]}" ec2 terminate-instances --instance-ids "$INSTANCE" --output text || bad=1
  try "${AWS[@]}" ec2 wait instance-terminated --instance-ids "$INSTANCE" || bad=1
  state=$(value terminated "${AWS[@]}" ec2 describe-instances --instance-ids "$INSTANCE" \
    --query 'Reservations[0].Instances[0].State.Name' --output text) || state='not answered'
  if [[ $state == terminated ]]; then ok "$INSTANCE is terminated"; else err "$INSTANCE is $state, not terminated: check it by hand"; bad=1; fi
  [[ -n $VOLUMES && $VOLUMES != - ]] || { err "the volume's id is unknown: look for the tag project=$TAG by hand"; return 1; }
  for volume in ${VOLUMES//,/ }; do
    said=''
    for _ in {1..12}; do    # AWS deletes the volume a moment after the server
      # Only AWS's own "no such volume" proves it: an error of another kind says nothing.
      said=$(value InvalidVolume.NotFound "${AWS[@]}" ec2 describe-volumes --volume-ids "$volume" --query 'Volumes[].State' --output text 2>&1) || true
      [[ $said != *InvalidVolume.NotFound* ]] || break
      sleep "$POLL"
    done
    if [[ $said == *InvalidVolume.NotFound* ]]; then ok "$volume is gone"; else err "$volume is not confirmed gone ($said): check it by hand"; bad=1; fi
  done
  return "$bad"
}
