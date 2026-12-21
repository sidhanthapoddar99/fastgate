#!/bin/sh
# Installs fastgate from its GitHub Releases, or updates it.
#
#   curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh
#   curl -fsSL … | sh -s -- --version 0.2.1 --to ~/bin
#
# It picks the file for this system, checks it against the release's SHA256SUMS, starts it once, and
# only then puts it in place. So a failed download or a wrong file leaves an installed fastgate as it was.
# A release can lack a system whose build failed; then it installs the newest release that has one.
# Then it hands over to `fastgate setup --welcome`, which tells a coding agent from a person: a person
# at a terminal gets the setup screen, an agent the next steps in plain text.
set -eu

REPO=https://github.com/sidhanthapoddar99/fastgate
API="https://api.github.com/repos/sidhanthapoddar99/fastgate/releases?per_page=100"

usage() {
  cat <<'H'
Installs fastgate, or updates it.

Usage: install.sh [--version X.Y.Z] [--to FOLDER] [--yes]

  --version X.Y.Z  the version to install  (default: the newest release with a file for this system)
  --to FOLDER      the folder for the program  (default: ~/.local/bin)
  --from URL       a folder laid out as GitHub's releases, in place of GitHub: download/v<version>/
                   and latest/download/ with the files, and list.json, the list GitHub's API gives
  -y, --yes        ask nothing: keep the settings already set and the recommended ones for the rest
  -h, --help       show this help

Systems: Linux (glibc 2.28 or newer), macOS and Windows (from Git Bash), each on x86_64 and arm64.
H
}

say() { printf '%s\n' "$*"; }
die() { printf 'fastgate install: %s\n' "$*" >&2; exit 1; }

# Colour only for a person's terminal; a pipe, such as an agent reads, or NO_COLOR gets plain words.
# The tick needs UTF-8, so another locale gets the word ok.
if [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-dumb}" != dumb ]; then
  bold=$(printf '\033[1m') green=$(printf '\033[32m') plain=$(printf '\033[0m')
else
  bold='' green='' plain=''
fi
case ${LC_ALL:-${LC_CTYPE:-${LANG:-}}} in
  *[Uu][Tt][Ff]-8*|*[Uu][Tt][Ff]8*) tick='✓' ;;
  *) tick='ok' ;;
esac
done_() { printf '%s%s%s %s\n' "$green" "$tick" "$plain" "$*"; }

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

# Hands over to the program, which tells an agent from a person. Its stdin is the terminal when
# there is one, also under `curl | sh`, whose stdin is the download; its stdout stays this script's,
# so an agent reads its answer. A release older than `setup --welcome` gets the old two steps.
greet() { # <program>
  tty=/dev/null
  if (: </dev/tty) 2>/dev/null; then tty=/dev/tty; fi
  if "$1" setup --help 2>/dev/null | grep -q -e --welcome; then
    "$1" setup --welcome ${yes:+--yes} <"$tty" ||
      say "Run \`fastgate setup\` to pick the theme and settings; the recommended ones are in use."
    return
  fi
  # The program is in place, so a home that cannot be made now is a note: the first run makes it.
  "$1" home init || say "Run \`fastgate home init\` once the message above is solved."
  if [ -z "$yes" ] && [ "$tty" = /dev/tty ] && "$1" setup --help >/dev/null 2>&1; then
    "$1" setup </dev/tty >/dev/tty 2>&1 && return
  fi
  say "Run \`fastgate setup\` to pick the theme and settings; the recommended ones are in use."
}

fetch() { # <url> <file>
  curl -fsSL --retry 3 -o "$2" "$1" || die "could not download $1"
}

# The program's archive, with a progress bar on a person's terminal, then its size and time.
download() { # <url> <file>
  bar=--silent
  if [ -t 2 ]; then bar=--progress-bar; fi
  curl -fSL "$bar" --retry 3 -w '%{size_download} %{time_total}' -o "$2" "$1" >"$work/took" ||
    die "could not download $1"
  done_ "$(awk '{ printf "downloaded %.1f MiB in %.1f s", $1 / 1048576, $2 }' "$work/took")"
}

# 0 when the file came, 1 when the server says it is not there (HTTP 404, or no such local file);
# any other failure stops the install, because a release that cannot be read is not a missing one.
# It leaves the headers of every answer on the way, so a redirect's address can be read.
probe() { # <url> <file>
  code=$(curl -sL --retry 3 -D "$work/headers" -w '%{http_code}' -o "$2" "$1") && status=0 || status=$?
  case $status:$code in
    0:200|0:000) return 0 ;;
    0:404|37:*) return 1 ;;
  esac
  die "could not download $1"
}

# The system's family, as the release notes name it.
family() { # <target>
  case $1 in *linux*) echo Linux ;; *darwin*) echo macOS ;; *) echo Windows ;; esac
}

# The folder of one release's files.
base_of() { # <tag>
  echo "$releases/download/$1"
}

# The version of the newest release, from the headers `probe` left, or nothing. GitHub redirects
# latest/download/ to the release's own address, which names its tag, and that one to a store whose
# address names no version. So every redirect counts, not only the last address.
redirected() {
  [ -f "$work/headers" ] || return 0
  LC_ALL=C tr -d '\r' < "$work/headers" | LC_ALL=C sed -n \
    's|^[Ll][Oo][Cc][Aa][Tt][Ii][Oo][Nn]:.*/download/v\([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)/SHA256SUMS$|\1|p' |
    tail -n 1
}

# Whether a SHA256SUMS file names the archive.
names() { # <SHA256SUMS> <archive>
  awk -v name="$2" '$2 == name || $2 == "*" name { found = 1 } END { exit !found }' "$1"
}

# Every release's tag, the highest version first, from GitHub's list of releases or, with --from,
# the file `releases` that holds the same list. Only x.y.z tags count, because a tag with a
# suffix is a try that publishes nothing.
tags() {
  if [ -n "$from" ]; then
    fetch "$from/list.json" "$work/releases"
  elif [ -n "${GITHUB_TOKEN:-}" ]; then
    curl -fsSL --retry 3 -H "Authorization: Bearer $GITHUB_TOKEN" -o "$work/releases" "$API" ||
      die "could not list the releases at $API"
  else
    curl -fsSL --retry 3 -o "$work/releases" "$API" ||
      die "could not list the releases at $API; with GITHUB_TOKEN set, GitHub allows more requests"
  fi
  # One JSON token a line, strings whole, so a brace or a key inside a string or a nested object is
  # never read as a release's own. A release's own keys sit at depth 1; a draft or a prerelease is
  # left out, whatever the order of its keys.
  grep -oE '"([^"\\]|\\.)*"|[][{}:]|true|false|null|-?[0-9][0-9.eE+-]*' "$work/releases" | awk '
    $0 == "{" { depth++; if (depth == 1) { tag = ""; skip = 0 } want = ""; next }
    $0 == "}" { if (depth == 1 && tag != "" && !skip) print tag; depth--; want = ""; next }
    $0 == ":" { if (depth == 1) want = key; next }
    want != "" {
      if (want == "\"tag_name\"") tag = $0
      else if ((want == "\"draft\"" || want == "\"prerelease\"") && $0 == "true") skip = 1
      want = ""; next
    }
    { key = $0 }' |
    sed -n 's/^"v\([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)"$/\1/p' |
    sort -u -t . -k 1,1nr -k 2,2nr -k 3,3nr | sed 's/^/v/'
}

# Sets base and version to the newest release whose SHA256SUMS names the archive, and says so when
# that is not the newest release.
walk_back() {
  tags > "$work/tags"
  list=$(cat "$work/tags")
  [ -n "$list" ] || die "found no release of fastgate"
  newest=''
  for tag in $list; do
    # A release with no SHA256SUMS is not one this installer can check, so it does not count.
    probe "$(base_of "$tag")/SHA256SUMS" "$work/SHA256SUMS" || continue
    [ -n "$newest" ] || newest=$tag
    if names "$work/SHA256SUMS" "$archive"; then
      base=$(base_of "$tag") version=${tag#v}
      [ "$tag" = "$newest" ] ||
        say "fastgate ${newest#v} has no $(family "$target") build; installing $version"
      return
    fi
  done
  die "no release of fastgate has a file for $target; build it from the source: $REPO"
}

sum_of() { # <file>
  if command -v sha256sum >/dev/null 2>&1; then sha256sum < "$1" | cut -d ' ' -f 1
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 < "$1" | cut -d ' ' -f 1
  else die "neither sha256sum nor shasum is here, so the download cannot be checked"
  fi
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
  from=${from%/} releases=${from:-$REPO/releases}
  releases=${releases%/}

  target=$(system)
  case $target in
    *windows*) archive=fastgate-$target.zip program=fastgate.exe ;;
    *) archive=fastgate-$target.tar.gz program=fastgate ;;
  esac

  work=$(mktemp -d)
  new=''
  trap 'rm -rf "$work"; [ -z "$new" ] || rm -f "$new"' EXIT
  trap 'exit 130' INT TERM HUP

  if [ -n "$version" ]; then
    version=${version#v} base=$(base_of "v${version#v}")
    probe "$base/SHA256SUMS" "$work/SHA256SUMS" || die "there is no release $version with a SHA256SUMS at $base"
    names "$work/SHA256SUMS" "$archive" ||
      die "fastgate $version has no $(family "$target") build ($archive); pick another version with --version"
  elif probe "$releases/latest/download/SHA256SUMS" "$work/SHA256SUMS" && names "$work/SHA256SUMS" "$archive"; then
    version=$(redirected) || version=''
    # The rest comes from that one release, also when a newer one is published meanwhile.
    if [ -n "$version" ]; then base=$(base_of "v$version"); else base=$releases/latest/download; fi
  else
    walk_back
  fi

  say "${bold}Installing fastgate ${version:-(newest)} for $(family "$target") ${target%%-*} in $to${plain}"
  download "$base/$archive" "$work/$archive"
  want=$(awk -v name="$archive" '$2 == name || $2 == "*" name { print $1 }' "$work/SHA256SUMS")
  [ -n "$want" ] || die "SHA256SUMS does not name $archive"
  have=$(sum_of "$work/$archive")
  [ "$have" = "$want" ] || die "$archive is not the file the release names: its SHA-256 is $have, not $want"
  done_ "SHA-256 matches the release"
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
  if [ -z "$version" ]; then
    say "could not read the newest release's version, so it was not checked against the program's"
  elif [ "$said" != "fastgate ${version#v}" ]; then
    die "the release holds $said, not ${version#v}"
  fi
  mv -f "$new" "$to/$program" || die "could not replace $to/$program; end the fastgate that is running, then try again"
  new=''
  done_ "installed $said in $to"
  say ''
  greet "$to/$program"

  found=$(command -v fastgate 2>/dev/null || true)
  case $found in
    "$to/fastgate"|"$to/fastgate.exe") ;;
    '') say "Add $to to your PATH to start it by its name." ;;
    *) say "Your PATH finds another fastgate first: $found" ;;
  esac
}

# The last line starts it, so a download that breaks off runs nothing.
main "$@"
