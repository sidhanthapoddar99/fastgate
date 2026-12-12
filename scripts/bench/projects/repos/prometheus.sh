# repos/prometheus.sh — prometheus/prometheus, a Go module.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=prometheus
URL=https://github.com/prometheus/prometheus.git
COMMIT=24980420784ae1e9a04e1b0ba8269181ae726984
TOOLS=(go-test fastgate)
LEAF=cmd/promtool/main.go                  # a main package; nothing can import it
SHARED=model/labels/labels_common.go       # label sets; most packages' tests build it
COMMENT='//'

repo_setup() {          # $1 = checkout
  cd "$1" || return
  go mod download
  install_config "$1" prometheus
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

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home
  chmod -R u+w "${3:?}" 2>/dev/null
  rm -rf "${3:?}"/*
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  mkdir -p "$GOTMPDIR"    # make_cold may have emptied the cache home
  case $1 in
    go-test)  go test ./... ;;
    fastgate|fastgate-nocache) fastgate_run "$1" ;;
  esac
}

worktree_setup() {      # $1 = a new worktree
  install_config "$1" prometheus
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  printf '%s\n' "$3"
}
