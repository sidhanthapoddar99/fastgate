# repos/toy.sh — the project of the harness's own tests: no build, and one case per file in data/.
source "${BENCH_COMMON:?}"

REPO=toy
URL=local:toy
COMMIT=$(git -C "$FG_LAB/src/toy" rev-parse HEAD)
LANGUAGE=Toy
TOOLS=(own fastgate)
LEAF=data/a
SHARED=data/b
DOCS=README.md
COMMENT='#'
CODE_EDIT='note = {note}'
BREAKS=(child-data dist-built)
BREAK_FILE[child-data]=data/child
BREAK_LINE[child-data]='{note}'
BREAK_CASE[child-data]=child
BREAK_FILE[dist-built]=data/dist       # ignored by Git
BREAK_LINE[dist-built]='{note}'
BREAK_CASE[dist-built]=dist
PATH=$FG_LAB/bin:$PATH

repo_setup() { echo fine > "$1/data/dist"; install_config "$1" toy; }
tool_env() { if is_fastgate "$1"; then fastgate_env "$2"; fi; }
make_cold() { rm -rf "${3:?}"/*; }
run_tool() {
  cd "$2" || return
  case $1 in
    own)       phase build true; phase test bash -c '! grep -l broken data/* && echo "=== $(ls data | wc -l) passed in 0.1s ==="' ;;
    fastgate*) fastgate_run "$1" ;;
    *)         no_tool "$1" ;;
  esac
}
worktree_setup() { repo_setup "$1"; }
disk_paths() { printf '%s\n' "$3"; }
