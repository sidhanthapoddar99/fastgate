#!/usr/bin/env bash
# Clone one project at its pinned commit, for a benchmark that must not touch the project's own checkout.
# Usage: clone-source.sh <git checkout> <commit> <new folder>
# The clone holds tracked files only. It stops when one of them is an env file, because the clone may
# go to a server.
set -euo pipefail
(( $# == 3 )) || { echo "usage: clone-source.sh <git checkout> <commit> <new folder>" >&2; exit 2; }
[[ ! -e $3 ]] || { echo "$3 exists already" >&2; exit 1; }
git clone -q --no-local --no-checkout "$1" "$3"
git -C "$3" checkout -q --detach "$2"
tracked=$(git -C "$3" ls-files)
if grep -E '(^|/)\.env(\.|$)' <<< "$tracked" | grep -vE '(^|/)\.env\.template$' >&2; then
  echo "refused: $1 tracks the env files above" >&2; exit 1
fi
