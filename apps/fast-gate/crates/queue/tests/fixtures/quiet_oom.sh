# Called by a fixture with its owned fast-gate slice, a byte cap and the allocator argv.
set -eu
slice=$1
cap=$2
shift 2

case "$slice" in /sys/fs/cgroup/*/*.slice) ;; *) exit 5 ;; esac
test -d "$slice"
if [ ! -S "${XDG_RUNTIME_DIR:-}/systemd/private" ]; then
    export XDG_RUNTIME_DIR=/run/user/$(id -u)
fi
unset DBUS_SESSION_BUS_ADDRESS

exec systemd-run --user --scope --quiet --collect --expand-environment=no \
    --slice="${slice##*/}" -p OOMPolicy=continue -p "MemoryMax=$cap" \
    -p MemorySwapMax=0 -p RuntimeMaxSec=15s -- /bin/bash -euc '
        own=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)
        test "${own%/*}" = "$1"
        test "$(cat "$own/memory.max")" = "$2"
        test "$(cat "$own/memory.swap.max")" = 0
        test "$(systemctl --user show --property=OOMPolicy --value -- "${own##*/}")" = continue
        shift 2
        exec "$@"
    ' quiet-oom-fixture "$slice" "$cap" "$@"
