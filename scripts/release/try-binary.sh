#!/usr/bin/env bash
# release/try-binary.sh — try a built fastgate as a new user would, on the system it is for.
#
#   bash scripts/release/try-binary.sh <folder with the archive for this system> <version>
#
# It lays the folder's archives out as a release of <version>, with their SHA256SUMS, installs the one
# for this system from there with install.sh, then uses it on a new Rust project: a first run
# passes, an unchanged one answers from its last pass, a broken test fails, and two checks run beside
# each other. A project whose config has the form of 0.8 is refused with one error that names the way
# over, which only a release build does, and runs after that command. On Linux and macOS another project
# gives its test a server that fastgate starts, watches and ends, and the server of the last one fails to
# start: its lines are shown and its secret is not. Windows has no resources. It exits 1 at the first step
# that does not. Needs git, curl and cargo, and no Docker. With TRY_WORK set, it works in that folder and
# keeps it.
set -euo pipefail
(( $# == 2 )) || { echo "usage: try-binary.sh <folder> <version>" >&2; exit 2; }
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
files=$(cd "$1" && pwd) version=$2
die() { printf '✗ %s\n' "$*" >&2; exit 1; }

# TRY_WORK names an empty or new folder to work in and keep, so a failed try's logs can be read.
if [[ -n ${TRY_WORK:-} ]]; then
  work=$TRY_WORK
  ! command -v cygpath >/dev/null || work=$(cygpath -u "$work")
  mkdir -p -- "$work"
  [[ -z $(ls -A -- "$work") ]] || die "TRY_WORK $work is not empty"
else
  work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
fi
# The release as install.sh finds it on GitHub: download/v<version>/ with the files and their SHA256SUMS.
release=$work/from/download/v$version
mkdir -p "$release"
cp "$files"/fastgate-* "$release/"
if command -v sha256sum >/dev/null; then sum=(sha256sum); else sum=(shasum -a 256); fi
(cd "$release" && "${sum[@]}" fastgate-* > SHA256SUMS)
# curl on Windows wants a drive letter in a file URL.
url=file://$work/from
! command -v cygpath >/dev/null || url=file:///$(cygpath -m "$work/from")

export PATH="$work/bin:$PATH" FASTGATE_HOME="$work/home"
! command -v cygpath >/dev/null || FASTGATE_HOME=$(cygpath -m "$work/home")
sh "$root/install.sh" --from "$url" --version "$version" --to "$work/bin"
[[ $(fastgate --version) == "fastgate $version" ]] || die "the installed program is not fastgate $version"
[[ -f $work/home/VERSION && -f $work/home/fastgate.yaml ]] || die "install.sh did not create the home"

mkdir -p "$work/project/src"; cd "$work/project"
printf '[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2021"\n' > Cargo.toml
write_lib() { # <the sum the test expects>
  printf 'pub fn add(a: i32, b: i32) -> i32 { a + b }\n#[test]\nfn adds() { assert_eq!(add(1, 2), %s); }\n' "$1" > src/lib.rs
}
write_lib 3
printf 'target/\n' > .gitignore
commit() { git add -A; git -c user.name=sample -c user.email=sample@localhost commit -qm "$1"; }
git init -q; cargo generate-lockfile --offline
commit sample

run() { # <expected exit code> <text the output holds> <arguments…>; the output stays in $said
  local want=$1 text=$2 code=0; shift 2
  echo "· fastgate $*"
  said=$(fastgate "$@" 2>&1) || code=$?
  printf '%s\n' "$said" | sed 's/^/    /'
  if [[ $code != "$want" ]]; then
    # The run's own report says why it ended; without it a failed try names only an exit code.
    echo "    the last run's report:"
    fastgate last 2>&1 | sed 's/^/      /' || true
    die "fastgate $* ended with $code, not $want"
  fi
  [[ $said == *"$text"* ]] || die "fastgate $* did not say: $text"
}
run 0 '' init
[[ -f .fastgate/fastgate.yaml ]] || die "init wrote no .fastgate/fastgate.yaml"
boundaries=(.fastgate/boundaries/*.yaml)
[[ -f ${boundaries[0]} && ${#boundaries[@]} == 1 ]] || die "init wrote not one boundary for one crate: ${boundaries[*]}"
# Exercise Git's Windows checkout conversion on every host in the binary matrix.
printf '*.yaml text eol=crlf\n' > .gitattributes
commit config
rm .fastgate/fastgate.yaml "${boundaries[0]}"
git checkout-index -- .fastgate/fastgate.yaml "${boundaries[0]}"
[[ $(git ls-files --eol -- .fastgate/fastgate.yaml "${boundaries[0]}" | grep -c "w/crlf") == 2 ]] ||
  die "Git did not check out the config with CRLF"
run 0 'green' run
# About one run in a hundred starts a target to check its stored pass, so one run alone proves nothing.
for try in 1 2 3; do
  said=$(fastgate run 2>&1) || die "an unchanged run failed: $said"
  [[ $said != *reused* ]] || break
  (( try < 3 )) || die "an unchanged run never answered from its last pass: $said"
done
echo "· an unchanged run answers from its last pass"
write_lib 4
run 1 'red' run
write_lib 3
run 0 'green' run

# Two checks at once run in workers of their own, whose reports come back through the platform's link.
cat >> "${boundaries[0]}" <<'YAML'

custom:
  beside:
    type: test
    run: [git, --version]
YAML
commit 'two checks'
run 0 'green · 2 ' run --no-cache

# project <folder> — a new project there, without its config.
project() { mkdir -p "$work/$1/.fastgate/boundaries"; cd "$work/$1"; git init -q; }

project old
printf '[test]\nbudget = "30s"\n' > fastgate.toml
printf 'paths = ["**"]\n[target.smoke]\nrunner = "command"\ncommand = ["git", "--version"]\n' > .fastgate/boundaries/all.toml
commit sample
run 2 'fastgate config migrate' run
run 0 '' config migrate --write
run 0 'green' run

# with_resource <folder> <resource file's text> — a new project, whose one test needs the resource.
with_resource() {
  project "$1"
  mkdir .fastgate/resources
  printf 'id: %s\n' "$1" > .fastgate/fastgate.yaml
  printf '%s\n' "$2" > .fastgate/resources/web.yaml
  cat > .fastgate/boundaries/api.yaml <<'YAML'
paths: ["**"]
custom:
  smoke:
    type: test
    run: [sh, smoke.sh]
    resources: [web.server]
YAML
  # The test marks its start outside the project, reaches the server and leaves its process ID there.
  printf 'set -eu\n: > ../%s.ran\nkill -0 "$SERVER"\necho "$SERVER" > ../%s.pid\n' "$1" "$1" > smoke.sh
  commit sample
}
if command -v cygpath >/dev/null; then
  echo "· resources need Linux or macOS, so this system tries none"
else
  with_resource server 'services:
  server:
    request: { SERVER_DIR: folder }
    run:
      - { run: [sh, -c, "echo $$ > \"$SERVER_DIR/pid\"; exec sleep 300"], background: true }
      - [sh, -c, "until [ -s \"$SERVER_DIR/pid\" ]; do sleep 0.1; done; echo \"SERVER=$(cat \"$SERVER_DIR/pid\")\" >> \"$FASTGATE_ENV\""]
    export: [SERVER]'
  run 0 'green' run
  [[ -e $work/server.ran && -s $work/server.pid ]] || die "the test that needs the server never ran"
  ! kill -0 "$(cat "$work/server.pid")" 2>/dev/null || die "the server outlived the run"

  secret='try-secret-value'
  with_resource broken "services:
  server:
    env: { API_TOKEN: $secret }
    run:
      - { run: [sleep, '300'], background: true }
      - [sh, -c, 'echo \"token \$API_TOKEN\"; echo the port is taken >&2; exit 3']
    export: [SERVER]"
  run 3 'the port is taken' run
  [[ $said == *'token [redacted]'* ]] || die "the failed start did not show its first line with the secret hidden"
  [[ $said != *"$secret"* ]] || die "the failed start showed its secret"
  [[ ! -e $work/broken.ran ]] || die "the test ran although its server never started"
fi
echo "✓ fastgate $version works on $(uname -sm)"
