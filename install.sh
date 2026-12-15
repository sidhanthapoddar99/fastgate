#!/bin/sh
# Installs fastgate from its GitHub Releases, or updates it.
#
#   curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh
#   curl -fsSL … | sh -s -- --version 0.2.1 --to ~/bin
#
# It picks the file for this system, checks it against the release's SHA256SUMS, starts it once, and
# only then puts it in place. So a failed download or a wrong file leaves an installed fastgate as it was.
# Then, on a terminal, it runs `fastgate setup`, where the person picks the theme and a few settings.
set -eu

REPO=https://github.com/sidhanthapoddar99/fastgate

usage() {
  cat <<'H'
Installs fastgate, or updates it.

Usage: install.sh [--version X.Y.Z] [--to FOLDER] [--yes]

  --version X.Y.Z  the version to install  (default: the newest release)
  --to FOLDER      the folder for the program  (default: ~/.local/bin)
  --from URL       a folder that holds the release's files, in place of GitHub
  -y, --yes        ask nothing: skip `fastgate setup`, which keeps the recommended settings
  -h, --help       show this help

Systems: Linux (glibc 2.28 or newer), macOS and Windows (from Git Bash), each on x86_64 and arm64.
H
}

say() { printf '%s\n' "$*"; }
die() { printf 'fastgate install: %s\n' "$*" >&2; exit 1; }

# The Rust name of this system, which the release's files carry.
system() {
  os=$(uname -s) arch=$(uname -m)
  # Under Rosetta, and in an x86_64 Git Bash on arm64, `uname -m` names the emulated processor.
  case $os in
    Darwin) [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" != 1 ] || arch=arm64 ;;
    MINGW*|MSYS*|CYGWIN*)
      case "${PROCESSOR_ARCHITEW6432:-} ${PROCESSOR_IDENTIFIER:-} $os" in *ARM64*|*ARMv8*) arch=arm64 ;; esac ;;
  esac
  case $arch in
    x86_64|amd64) arch=x86_64 ;;
    arm64|aarch64) arch=aarch64 ;;
    *) die "there is no build for the processor $arch; build it from the source: $REPO" ;;
  esac
  case $os in
    Linux)
      if ldd --version 2>&1 | grep -qi musl; then
        die "there is no build for a Linux with musl, such as Alpine; build it from the source: $REPO"
      fi
      echo "$arch-unknown-linux-gnu" ;;
    Darwin) echo "$arch-apple-darwin" ;;
    MINGW*|MSYS*|CYGWIN*) echo "$arch-pc-windows-msvc" ;;
    *) die "there is no build for $os; build it from the source: $REPO" ;;
  esac
}

# Runs `fastgate setup` on the terminal, also under `curl | sh`, whose stdin is the download. With
# --yes, with no terminal, or with a release older than setup, it asks nothing and says how to.
choose() { # <program>
  if [ -z "$yes" ] && (: </dev/tty) 2>/dev/null && "$1" setup --help >/dev/null 2>&1; then
    "$1" setup </dev/tty >/dev/tty 2>&1 && return
  fi
  say "Run \`fastgate setup\` to pick the theme and settings; the recommended ones are in use."
}

fetch() { # <url> <file>
  curl -fsSL --retry 3 -o "$2" "$1" || die "could not download $1"
}

sum_of() { # <file>
  if command -v sha256sum >/dev/null 2>&1; then sha256sum < "$1"
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 < "$1"
  else die "neither sha256sum nor shasum is here, so the download cannot be checked"
  fi | cut -d ' ' -f 1
}

main() {
  version='' to='' from='' yes=''
  while [ $# -gt 0 ]; do
    case $1 in
      --version) version=${2:?--version needs a version}; shift 2 ;;
      --to) to=${2:?--to needs a folder}; shift 2 ;;
      --from) from=${2:?--from needs a URL}; shift 2 ;;
      -y|--yes) yes=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) usage >&2; die "unknown option $1" ;;
    esac
  done
  command -v curl >/dev/null 2>&1 || die "curl is not here"
  [ -n "$to" ] || to=${HOME:?HOME is not set, so give a folder with --to}/.local/bin
  if [ -z "$from" ]; then
    if [ -n "$version" ]; then from=$REPO/releases/download/v${version#v}
    else from=$REPO/releases/latest/download
    fi
  fi

  target=$(system)
  case $target in
    *windows*) archive=fastgate-$target.zip program=fastgate.exe ;;
    *) archive=fastgate-$target.tar.gz program=fastgate ;;
  esac

  work=$(mktemp -d)
  new=''
  trap 'rm -rf "$work"; [ -z "$new" ] || rm -f "$new"' EXIT
  trap 'exit 130' INT TERM HUP

  say "downloading $archive"
  fetch "$from/SHA256SUMS" "$work/SHA256SUMS"
  fetch "$from/$archive" "$work/$archive"
  want=$(awk -v name="$archive" '$2 == name || $2 == "*" name { print $1 }' "$work/SHA256SUMS")
  [ -n "$want" ] || die "SHA256SUMS does not name $archive"
  have=$(sum_of "$work/$archive")
  [ "$have" = "$want" ] || die "$archive is not the file the release names: its SHA-256 is $have, not $want"
  case $archive in
    # Only Windows gets a zip, and every supported Windows has its own tar.exe, which reads zip.
    *.zip) "$(cygpath -u "${SYSTEMROOT:-C:\\Windows}")/System32/tar.exe" -xf "$work/$archive" -C "$work" "$program" ||
      die "could not unpack $archive" ;;
    *) tar -xzf "$work/$archive" -C "$work" "$program" || die "could not unpack $archive" ;;
  esac

  mkdir -p "$to" || die "could not make the folder $to"
  # Beside its place, so the last step is one rename and never a half-written program.
  new=$to/.fastgate-install-$$-$program
  cp "$work/$program" "$new" || die "could not write to $to"
  chmod 755 "$new"
  said=$("$new" --version 2>&1) || die "the program does not start here: $said"
  if [ -n "$version" ] && [ "$said" != "fastgate ${version#v}" ]; then
    die "the release holds $said, not ${version#v}"
  fi
  mv -f "$new" "$to/$program" || die "could not replace $to/$program; end the fastgate that is running, then try again"
  new=''
  say "installed $said in $to"
  # The program is in place, so a home that cannot be made now is a note: the first run makes it.
  "$to/$program" home init || say "Run \`fastgate home init\` once the message above is solved."
  choose "$to/$program"

  found=$(command -v fastgate 2>/dev/null || true)
  case $found in
    "$to/fastgate"|"$to/fastgate.exe") ;;
    '') say "Add $to to your PATH to start it by its name." ;;
    *) say "Your PATH finds another fastgate first: $found" ;;
  esac
}

# The last line starts it, so a download that breaks off runs nothing.
main "$@"
