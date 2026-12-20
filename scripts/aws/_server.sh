#!/usr/bin/env bash
# scripts/aws/_server.sh — what every `ctl aws` worker shares. SOURCE it after _lib.sh.
#
# A server is found by its tags, never from a saved file, so every checkout sees the same ones and a
# command can never reach a machine that is not tagged project=fastgate. Several may run at once: each then
# has a name in its `server` tag, and a command that does not say which one it means refuses. DRY=1 prints
# each command and runs none: no call to AWS and no ssh.
BENCH_DIR="$CTL_ROOT/scripts/bench"
source "$BENCH_DIR/workspace.sh"
source "$BENCH_DIR/_projects.sh"

TAG=fastgate                    # the value of the `project` tag on everything these commands make
# The types `ctl aws up` may start, with their on-demand price an hour in us-east-1 (other regions
# differ, the disk is extra). m7a.2xlarge has 8 real cores at a fixed speed, because a burstable type
# drifts under a long load; it is the default and the only type whose timings are published.
# c7a.24xlarge (96 cores, 192 GiB) and c7a.32xlarge (128 cores, 256 GiB) are for correctness checks only.
TYPES=(m7a.2xlarge c7a.24xlarge c7a.32xlarge)
declare -A HOURLY=([m7a.2xlarge]=0.464 [c7a.24xlarge]=4.9267 [c7a.32xlarge]=6.569)
TIMED_TYPE=${TYPES[0]}
INSTANCE_TYPE=$TIMED_TYPE
HOURLY_USD=${HOURLY[$INSTANCE_TYPE]}
MAX_HOURS=24
IMAGE=/aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id
HOST=fastgate-bench             # the ssh alias
POLL="${AWS_POLL_SECONDS:-15}"  # between two looks at something that takes a while
DRY=0
INSTANCE='' ADDRESS='' VOLUMES='' LAUNCHED='' LIMIT='' STATE='' NAME=''
TYPE_HELP="  --type TYPE   one of these, with its price an hour in us-east-1:"
for type in "${TYPES[@]}"; do
  TYPE_HELP+=$(printf '\n                  %-14s $%s%s' "$type" "${HOURLY[$type]}" "$([[ $type != "$TIMED_TYPE" ]] || echo '   (the default)')")
done
unset type
NAME_HELP="  --name NAME   which server, by its name or its id; needed only when several run"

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
# use_type <type> — the type of the server meant from now on, and its price; empty when no price is
# known, so a server started by hand with another type shows no cost rather than a wrong one.
use_type() { INSTANCE_TYPE="$1"; HOURLY_USD=''; [[ -z $1 ]] || HOURLY_USD="${HOURLY[$1]:-}"; }
# check_type <type> — die unless `ctl aws up` may start it.
check_type() { [[ -n $1 && -n ${HOURLY[$1]:-} ]] || die "the type must be one of ${TYPES[*]}, not '$1'"; }

# check_name <name> — die unless it can name a server. An id never can, so one word is never both.
check_name() { [[ $1 =~ ^[a-z][a-z0-9-]{0,30}$ && $1 != i-* ]] || die "a server's name is small letters, digits and dashes, not '$1'"; }

# servers <state,…> [<name or id>] — one line per tagged server: id, state, launch time, hours limit,
# address, volumes, name, type. The tag is checked twice, by AWS's filter and on what came back.
servers() {
  local filters=("Name=tag:project,Values=$TAG" "Name=instance-state-name,Values=$1") found
  case "${2:-}" in '') ;; i-*) filters+=("Name=instance-id,Values=$2") ;; *) filters+=("Name=tag:server,Values=$2") ;; esac
  found=$(value '' "${AWS[@]}" ec2 describe-instances --filters "${filters[@]}" --output json) || return 1
  [[ -n $found ]] || return 0
  jq -r --arg tag "$TAG" '.Reservations[].Instances[]
    | (reduce (.Tags // [])[] as $t ({}; .[$t.Key] = $t.Value)) as $tags
    | if $tags.project != $tag then error("\(.InstanceId) does not carry the tag project=\($tag)") else . end
    | [.InstanceId, .State.Name, .LaunchTime, $tags.hours // "-", .PublicIpAddress // "-",
       ([.BlockDeviceMappings[]?.Ebs.VolumeId] | join(",") | if . == "" then "-" else . end), $tags.server // "-",
       .InstanceType] | @tsv' <<< "$found"
}

# name_servers <lines of servers> — the same servers for a person: id, name, type and state.
name_servers() { awk -F '\t' '{ printf "  %s  %s  %s  %s\n", $1, ($7 == "-" ? "(no name)" : $7), $8, $2 }' <<< "$1"; }

# find_server [<name or id>] — load the one server that is meant, and write its ssh config in the log folder.
find_server() {
  local rows which="${1:-}"
  if (( DRY )); then
    show "${AWS[@]}" ec2 describe-instances --filters "Name=tag:project,Values=$TAG" 'Name=instance-state-name,Values=pending,running'
    rows=$(printf '%s\t' i-dryrun running "$(date -u +%FT%TZ)" "$MAX_HOURS" 192.0.2.10 vol-dryrun "${which:--}"; echo "$INSTANCE_TYPE")
  else
    rows=$(servers pending,running "$which") || die "refused: AWS did not name one server tagged project=$TAG"
  fi
  [[ -n $rows ]] || die "no running server tagged project=$TAG${which:+ is $which}"
  [[ $rows != *$'\n'* ]] || { err "several servers run; say which one with --name:"; name_servers "$rows" >&2; exit 1; }
  load_server "$rows"
}

load_server() {         # $1 = one line of servers
  local type
  IFS=$'\t' read -r INSTANCE STATE LAUNCHED LIMIT ADDRESS VOLUMES NAME type <<< "$1"
  [[ $NAME != - ]] || NAME=''
  use_type "$type"
  write_ssh_config
}

age()       { echo $(( $(date +%s) - $(date -d "$LAUNCHED" +%s) )); }     # the loaded server's, in seconds
clock()     { printf '%dh %02dm' $(( $1 / 3600 )) $(( $1 % 3600 / 60 )); }
usd()       { awk -v d="$1" 'BEGIN { printf "$%.2f", d }'; }                                    # dollars, as "$1.23"
# cost_of <seconds> — what the loaded server costs for so many seconds; "an unknown sum" when its type
# has no price here.
cost_of()   {
  [[ -n $HOURLY_USD ]] || { echo "an unknown sum ($INSTANCE_TYPE has no price here)"; return; }
  usd "$(awk -v s="$1" -v r="$HOURLY_USD" 'BEGIN { print s / 3600 * r }')"
}
# Two servers may give a run the same name, so a named server's results have a folder of their own.
results_dir() { echo "${1:-$LOGS_DIR/aws/results${NAME:+/$NAME}}"; }      # $1 = the folder asked for, or empty

commit_label() {        # $1 = a full commit id; what the server's build.txt calls that fastgate
  local version
  version=$(fastgate_version_at . "$1") || return 1
  echo "${version//[[:space:]]/}-${1:0:8}"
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
fetch() { try scp -q -F "$SERVER_DIR/ssh-config" "$HOST:$1" "$2"; }

# ── results ──
# pull_results <folder> — copy every run's results here. It returns 1 instead of exiting, so a caller
# that ends the server can decide what a failed copy means. Of a script's work folder it takes the files at
# the top and one folder down, which are its results; what lies deeper is its checkouts and their builds.
pull_results() {
  local names name missing=0 count=0
  mkdir -p "$1"
  try rsync -a --exclude '.env*' --exclude '/script-*/work/*/*/' -e "ssh -F $SERVER_DIR/ssh-config" "$HOST:fastgate-lab/bench/runs/" "$1/" || return 1
  names=$(value '' "${SSH[@]}" 'cd fastgate-lab/bench/runs && find . -path "./script-*" -prune -o -name metrics.json -print') || return 1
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
