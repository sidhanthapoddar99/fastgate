#!/usr/bin/env bash
# aws/up.sh — `ctl aws up`: start one benchmark server, prove that it will end by itself, and leave it
# running for push and run. A server that fails a proof is ended at once.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
source "$CTL_ROOT/scripts/aws/_server.sh"

usage() { print_help "aws up" "start the benchmark server" 'aws up [--type TYPE] [--name NAME] [--hours N] [--dry-run] [-h]' \
"Starts one server tagged project=$TAG, of $TIMED_TYPE unless --type says otherwise. It costs its type's
price an hour while it runs, and it ends by itself after the hours given; before the launch it prints that
price and the most the hours can cost.

Options
$TYPE_HELP
                only $TIMED_TYPE timings are published; the bigger types are for correctness checks
  --name NAME   start it beside other servers, under this name
  --hours N     1 to $MAX_HOURS   (default: BENCH_AWS_HOURS in .env, else $MAX_HOURS)
  --dry-run     print every command and run none
  -h, --help    show this help

Without --name it refuses when any tagged server is pending or running, and with it when one of that name
is. After the launch it checks that a
shutdown terminates the server, that its disk goes with it, and that the shutdown timer is set; when
one is wrong, it terminates the server at once." \
"Next: ctl aws push, then ctl aws run <plan>. ctl aws down ends the server early."; }

hours='' name=''
while (( $# )); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --type) check_type "${2:-}"; use_type "$2"; shift 2 ;;
    --hours) hours="${2:-}"; shift 2 || die "--hours needs a number" ;;
    --name) name="${2:-}"; shift 2 || die "--name needs a name"; check_name "$name" ;;
    --dry-run) DRY=1; shift ;;
    *) die "unknown argument $1; run ctl aws up -h" ;;
  esac
done
aws_setup
hours="${hours:-${BENCH_AWS_HOURS:-$MAX_HOURS}}"
disk="${BENCH_AWS_DISK_GB:-300}"
[[ $hours =~ ^[1-9][0-9]?$ ]] && (( hours <= MAX_HOURS )) || die "the hours must be 1 to $MAX_HOURS, not $hours"
[[ $disk =~ ^[1-9][0-9]{0,4}$ ]] || die "BENCH_AWS_DISK_GB must be a whole number of GB, not $disk"

running=$(servers pending,running "$name") || die "refused: AWS did not say whether a server runs already"
if [[ -n $running ]]; then
  err "refused: a server${name:+ named $name} is up already:"; name_servers "$running" >&2
  die "end it with ctl aws down, or start another beside it with a --name of its own"
fi

step "launching"
say "type      $INSTANCE_TYPE, about \$$HOURLY_USD an hour in us-east-1; at most $(cost_of $(( hours * 3600 ))) for its $hours hours, and the disk"
[[ $INSTANCE_TYPE == "$TIMED_TYPE" ]] || warn "only $TIMED_TYPE timings are published; use this one for correctness checks"
mkdir -p "$LOGS_DIR/aws"
boot="$LOGS_DIR/aws/user-data${name:+-$name}.sh"    # its own file, because several may start at once
{ head -n 1 "$CTL_ROOT/scripts/aws/_boot.sh"; echo "HOURS=$hours"; tail -n +2 "$CTL_ROOT/scripts/aws/_boot.sh"; } > "$boot"
image=$(value ami-dryrun "${AWS[@]}" ssm get-parameter --name "$IMAGE" --query Parameter.Value --output text)
group=$(value sg-dryrun "${AWS[@]}" ec2 describe-security-groups --filters "Name=tag:project,Values=$TAG" \
  --query 'SecurityGroups[0].GroupId' --output text)
[[ $image == ami-* ]] || die "AWS named no Ubuntu image: $image"
[[ $group == sg-* ]] || die "no security group is tagged project=$TAG"

INSTANCE=$(value i-dryrun "${AWS[@]}" ec2 run-instances --image-id "$image" --instance-type "$INSTANCE_TYPE" --count 1 \
  --key-name "$BENCH_AWS_KEY_NAME" --security-group-ids "$group" --instance-initiated-shutdown-behavior terminate \
  --block-device-mappings "[{\"DeviceName\":\"/dev/sda1\",\"Ebs\":{\"VolumeSize\":$disk,\"VolumeType\":\"gp3\",\"DeleteOnTermination\":true}}]" \
  --user-data "file://$boot" --metadata-options HttpTokens=required \
  --tag-specifications "ResourceType=instance,Tags=[{Key=project,Value=$TAG},{Key=Name,Value=$HOST},{Key=hours,Value=$hours}${name:+,{Key=server,Value=$name\}}]" \
                       "ResourceType=volume,Tags=[{Key=project,Value=$TAG}]" \
  --query 'Instances[0].InstanceId' --output text)
[[ $INSTANCE == i-* ]] || die "run-instances gave no instance id: $INSTANCE"

# Until every proof holds, this script owns the server: an interrupt or an error ends it too. After
# that nothing here may end it, because it must outlive this shell.
abandon() { trap - EXIT; warn "ending $INSTANCE, because it was not proved safe to leave running"; terminate_server || true; exit 1; }
trap abandon EXIT
trap 'exit 130' INT TERM HUP

try "${AWS[@]}" ec2 wait instance-running --instance-ids "$INSTANCE"
id="$INSTANCE"; find_server "$id"

step "checking that it ends by itself"
behaviour=$(value terminate "${AWS[@]}" ec2 describe-instance-attribute --instance-id "$id" \
  --attribute instanceInitiatedShutdownBehavior --query 'InstanceInitiatedShutdownBehavior.Value' --output text)
[[ $behaviour == terminate ]] || die "a shutdown would $behaviour the server, not terminate it"
ok "a shutdown terminates it"
deleted=$(value True "${AWS[@]}" ec2 describe-instances --instance-ids "$id" \
  --query 'Reservations[0].Instances[0].BlockDeviceMappings[].Ebs.DeleteOnTermination' --output text)
[[ $deleted =~ ^True([[:space:]]+True)*$ ]] || die "a disk would outlive the server: DeleteOnTermination is ${deleted:-not answered}"
ok "its disk goes with it"
timer=''
for _ in {1..40}; do    # sshd and the boot script need a minute or two
  timer=$(value 'Shutdown scheduled for (dry run)' "${SSH[@]}" 'shutdown --show' 2>&1) || true
  [[ $timer != *'scheduled for'* ]] || break
  sleep "$POLL"
done
[[ $timer == *'scheduled for'* ]] || die "no shutdown timer is set on the server: ${timer:-no answer}"
timer=$(grep -m1 'scheduled for' <<< "$timer")    # ssh's own notes come on the same stream
ok "its timer is set: ${timer%%,*}"
trap - EXIT INT TERM HUP

hr
say "server    ${name:+$name, }$id ($INSTANCE_TYPE)"
say "ends      by itself at $(date -u -d "$LAUNCHED + $hours hours" '+%F %H:%M UTC')"
say "cost      about \$$HOURLY_USD an hour in us-east-1, at most $(cost_of $(( hours * 3600 ))), and the disk"
