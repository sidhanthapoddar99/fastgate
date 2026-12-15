#!/usr/bin/env bash
# release/groups.sh — sort a release run's files into the OS groups that may ship, and say why the others may not.
#
#   bash scripts/release/groups.sh <built folder> <tried folder> <out folder>
#
# <built folder> holds the archives the build jobs made, <tried folder> a file named for each target
# whose try passed, holding the SHA-256 of the archive it tried. A group (Linux, macOS, Windows) passes
# only when every target in it was built and its archive is the one that passed the try; a target with
# no archive failed its build job, one with no mark or a mark for other bytes failed its try job. The passing groups' archives go to <out>/files with their SHA256SUMS, and <out>/systems.md
# says which systems this version covers and which stay on an earlier one, and why, for the release
# notes and the run's summary. It prints `any=true` when a group passed, else `any=false`, for
# $GITHUB_OUTPUT. A file it does not expect in either folder stops it, so this list and the workflow's
# matrix cannot drift apart unseen.
set -euo pipefail
(( $# == 3 )) || { echo "usage: groups.sh <built folder> <tried folder> <out folder>" >&2; exit 2; }
built=$1 tried=$2 out=$3
die() { printf '✗ %s\n' "$*" >&2; exit 1; }

FAMILIES=(Linux macOS Windows)
declare -A TARGETS=(
  [Linux]="x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu"
  [macOS]="x86_64-apple-darwin aarch64-apple-darwin"
  [Windows]="x86_64-pc-windows-msvc aarch64-pc-windows-msvc"
)

archive() { # <target>
  case $1 in *windows*) echo "fastgate-$1.zip" ;; *) echo "fastgate-$1.tar.gz" ;; esac
}

known_archives=() known_targets=()
for group in "${FAMILIES[@]}"; do
  for target in ${TARGETS[$group]}; do known_targets+=("$target"); known_archives+=("$(archive "$target")"); done
done
mkdir -p "$built" "$tried"
only() { # <folder> <the names it may hold…>
  local folder=$1 name; shift
  for name in "$folder"/*; do
    [[ -e $name ]] || continue
    [[ " $* " == *" ${name##*/} "* ]] || die "$name is not a file of the six systems"
  done
}
only "$built" "${known_archives[@]}"
only "$tried" "${known_targets[@]}"
# A folder that holds files already would ship them in the sums, so only a new or empty one is taken.
[[ ! -e $out || -z $(ls -A -- "$out") ]] || die "$out is not empty"

mkdir -p "$out/files"
covered=() missed=()
for group in "${FAMILIES[@]}"; do
  why=()
  for target in ${TARGETS[$group]}; do
    if [[ ! -f $built/$(archive "$target") ]]; then why+=("\`build $target\`")
    elif [[ ! -f $tried/$target || $(<"$tried/$target") != "$(sha256sum < "$built/$(archive "$target")" | cut -d ' ' -f 1)" ]]; then
      why+=("\`try $target\`")
    fi
  done
  if (( ${#why[@]} )); then
    jobs=${why[0]}
    for job in "${why[@]:1}"; do jobs+=" and $job"; done
    missed+=("$group|$jobs")
  else
    covered+=("$group")
    for target in ${TARGETS[$group]}; do cp "$built/$(archive "$target")" "$out/files/"; done
  fi
done

if (( ${#covered[@]} )); then
  (cd "$out/files" && sha256sum fastgate-* > SHA256SUMS)
fi
{
  echo "## Systems"
  echo
  if (( ${#covered[@]} )); then
    list=$(printf '%s, ' "${covered[@]}"); list=${list%, }
    echo "This version covers ${list}, each on x86_64 and arm64."
  else
    echo "This version covers no system."
  fi
  for entry in "${missed[@]}"; do
    group=${entry%%|*} jobs=${entry#*|}
    echo
    echo "$group stays on an earlier version, because $jobs failed. \`install.sh\` installs the newest release that has a $group build."
  done
} > "$out/systems.md"
if (( ${#covered[@]} )); then echo "any=true"; else echo "any=false"; fi
