# repos/sphinx.sh — sphinx-doc/sphinx, an ordinary pytest project that pytest-xdist can run.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=sphinx
URL=https://github.com/sphinx-doc/sphinx.git
COMMIT=7b2c103eaa4cabf0ac47224c444cf0cbc7c745e5   # v9.2.0; a release, because a development build asks Git for its hash at import
LANGUAGE=Python
TOOLS=(pytest fastgate)
LEAF=tests/test_util/test_util_matching.py # a test file; nothing imports it
SHARED=sphinx/util/osutil.py               # path helpers, imported across the package
COMMENT='#'
CODE_EDIT='_FASTGATE_BENCH = "{note}"'
BREAKS=(name-githubpages folder-template)
# Only a conf.py under tests/roots names this module, as text. No test file imports it, so a selection
# that follows import statements alone misses tests/test_extensions/test_ext_githubpages.py.
BREAK_FILE[name-githubpages]=sphinx/ext/githubpages.py
BREAK_LINE[name-githubpages]='raise RuntimeError("{note}")'
BREAK_CASE[name-githubpages]=githubpages
# A Jinja template of the package. No Python file names it whole; autosummary builds its path.
BREAK_FILE[folder-template]=sphinx/ext/autosummary/templates/autosummary/module.rst
BREAK_LINE[folder-template]='{% fastgate_bench "{note}" %}'
BREAK_CASE[folder-template]=autosummary

repo_setup() {          # $1 = checkout, $2 = tool
  cd "$1" || return
  uv sync --frozen --group test
  install_config "$1" "$(config_name sphinx "$2")"
}

tool_env() {            # $1 = tool, $2 = cache home
  is_fastgate "$1" && fastgate_env "$2"
  return 0
}

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home
  rm -rf "$2/.pytest_cache"
  find "$2/sphinx" "$2/tests" -name __pycache__ -type d -prune -exec rm -rf {} +
  rm -rf "${3:?}"/*
}

# The own command is the project's CI command (.github/workflows/main.yml) with 8 workers.
run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    pytest)     uv run --frozen python -m pytest -n 8 --dist=worksteal ;;
    fastgate*)  fastgate_run "$1" ;;
    *)          no_tool "$1" ;;
  esac
}

worktree_setup() { repo_setup "$1" "$2"; }

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  printf '%s\n' "$2/.pytest_cache" "$3"
}
