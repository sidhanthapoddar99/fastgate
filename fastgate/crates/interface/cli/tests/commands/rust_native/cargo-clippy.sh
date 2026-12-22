#!/bin/sh
# Clippy's front end: it names the driver beside itself and starts the Cargo that `CARGO` names.
set -eu
test "$1" = clippy
shift
RUSTC_WORKSPACE_WRAPPER="$(cd "$(dirname "$0")" && pwd -P)/clippy-driver"
export RUSTC_WORKSPACE_WRAPPER
exec "$CARGO" check "$@"
