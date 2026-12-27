# repos/prometheus.sh — prometheus/prometheus, a Go module.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=prometheus
URL=https://github.com/prometheus/prometheus.git
COMMIT=24980420784ae1e9a04e1b0ba8269181ae726984
LANGUAGE=Go
TOOLS=(go-test fastgate)
MORE_TOOLS=(go-count)                      # the own command with -json, which also counts the cases
LEAF=cmd/promtool/main.go                  # a main package; nothing can import it
SHARED=model/labels/labels_common.go       # label sets; most packages' tests build it
COMMENT='//'
# A comment or an unused constant leaves every test program byte for byte as it was, so Go answers the
# whole run from its cache. An assignment in init() is linked into each program that uses the package.
CODE_EDIT='var fastgateBench string; func init() { fastgateBench = "{note}" }'
BREAKS=(child-rules child-config folder-docs)
BREAK_FILE[child-rules]=cmd/promtool/testdata/features.yml   # only a promtool that the test starts reads it
BREAK_LINE[child-rules]='  - name: [{note}'
BREAK_CASE[child-rules]=TestCheckRulesWithFeatureFlag
BREAK_FILE[child-config]=documentation/examples/prometheus.yml   # a started prometheus reads it
BREAK_LINE[child-config]='fastgate_bench: {note}'
BREAK_CASE[child-config]='Test(MaxBlockChunk|WALSegment|ModeSpecific)'
BREAK_FILE[folder-docs]=docs/command-line/promtool.md        # compared with what promtool writes
BREAK_LINE[folder-docs]='{note}'
BREAK_CASE[folder-docs]=TestDocumentation

repo_setup() {          # $1 = checkout, $2 = tool
  cd "$1" || return
  go mod download
  install_config "$1" "$(config_name prometheus "$2")"
}

# Each tool keeps Go's build and test-result cache in its own home, so make_cold empties it.
# Go builds test binaries in GOTMPDIR (else TMPDIR). fastgate points TMPDIR at its RAM scratch,
# capped at 2 GiB, which a cold build of prometheus's test binaries overflows (FG8024), so the
# build work folder goes to disk for both tools; tests' own temp files stay in TMPDIR.
tool_env() {            # $1 = tool, $2 = cache home
  export GOCACHE="$2/gocache" GOTMPDIR="$2/gotmp"
  mkdir -p "$GOTMPDIR"
  is_fastgate "$1" && fastgate_env "$2"
  return 0
}

# Go answers a test from its own cache, also after a data file that only a child process reads has changed.
truth_env() { export GOFLAGS="${GOFLAGS:+$GOFLAGS }-count=1"; }

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home
  chmod -R u+w "${3:?}" 2>/dev/null
  rm -rf "${3:?}"/*
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  mkdir -p "$GOTMPDIR"    # make_cold may have emptied the cache home
  case $1 in
    go-test)   go test ./... ;;
    go-count)  go test -json ./... ;;
    fastgate*) fastgate_run "$1" ;;
    *)         no_tool "$1" ;;
  esac
}

# The download also writes go.work.sum, which Git ignores and which counts for a pass. Without it a new
# worktree has other inputs than the first checkout.
worktree_setup() { repo_setup "$1" "$2"; }

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  printf '%s\n' "$3"
}
