#!/usr/bin/env bash
# release/tested.sh — did a test release of this commit pass already? Then its files ship as they are,
# because they were built from the same commit, tried and checked by the same jobs.
#
#   bash scripts/release/tested.sh <owner/repo> <workflow file> <tag> <sha>
#
# A test release is a run of the workflow for a tag <tag>-<name>. It counts only when a push started
# it, it built exactly <sha>, every job of it passed, and GitHub still keeps the files it would have
# published. It prints key=value lines for $GITHUB_OUTPUT, both empty when there is no such run:
#
#   tested_run     the run's id
#   tested_files   the name of the artifact with the files
#
# When GitHub does not answer, it says so and prints both empty, because building again is always
# right and only costs time. GH_TOKEN needs `actions: read`. It writes nothing.
set -euo pipefail
source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../common/_lib.sh"; cd "$CTL_ROOT"
(( $# == 4 )) || die "usage: tested.sh <owner/repo> <workflow file> <tag> <sha>"
repo=$1 workflow=$2 tag=$3 sha=$4
[[ $sha =~ ^[0-9a-f]{40}$ ]] || die "'$sha' is not a full commit"
require_tools curl jq

api=${GITHUB_API_URL:-https://api.github.com}; api=${api%/}
auth=(); [[ -z ${GH_TOKEN:-} ]] || auth=(-H "Authorization: Bearer $GH_TOKEN")
ask() { curl -fsS --retry 3 --max-time 30 -A project-setup-release-check -H 'Accept: application/vnd.github+json' ${auth[@]+"${auth[@]}"} "$api/repos/$repo/actions/$1"; }
answer() {
  printf 'tested_run=%s\ntested_files=%s\n' "$1" "$2"
  printf 'tested: %s\n' "$3" >&2
  exit 0
}

runs=$(ask "workflows/$workflow/runs?head_sha=$sha&event=push&status=success&per_page=100") \
  || answer "" "" "GitHub did not say which runs passed, so everything is built again"
ids=$(jq -r --arg tag "$tag-" --arg sha "$sha" '.workflow_runs[]
  | select(.event == "push" and .conclusion == "success" and .head_sha == $sha and (.head_branch | startswith($tag))) | .id' <<<"$runs") \
  || answer "" "" "GitHub's list of runs could not be read, so everything is built again"
for id in $ids; do
  # A run that was started again keeps the files of each attempt; the newest are those that passed.
  files=$(ask "runs/$id/artifacts?per_page=100" | jq -r '[.artifacts[]
    | select((.name | test("^release-[0-9]+$")) and (.expired | not))] | max_by(.created_at) | .name // empty') \
    || answer "" "" "GitHub did not say which files run $id has, so everything is built again"
  [[ -z $files ]] || answer "$id" "$files" "run $id built, tried and checked ${sha:0:12} already, so its files ship"
done
answer "" "" "no test release of ${sha:0:12} passed whole with files that GitHub still keeps, so everything is built now"
