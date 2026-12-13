# repos/pydantic.sh — pydantic/pydantic, a Python package (with its Rust core built at setup).
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=pydantic
URL=https://github.com/pydantic/pydantic.git
COMMIT=25159a92911c8460af656975e2605d969cd2d0bc
LANGUAGE=Python
TOOLS=(pytest fastgate fastgate-nocache testmon)   # pytest-xdist cannot run pydantic's suite
LEAF=pydantic/experimental/pipeline.py     # the experimental pipeline API; only its own tests import it
SHARED=pydantic/_internal/_repr.py         # repr helpers, imported by about 20 modules of the package
COMMENT='#'
CODE_EDIT='_FASTGATE_BENCH = "{note}"'
BREAKS=(folder-docs name-validate-call)
BREAK_FILE[folder-docs]=docs/concepts/validation_decorator.md    # tests/test_docs.py runs the examples in docs/
BREAK_FIND[folder-docs]="#> b'x x x x'"
BREAK_LINE[folder-docs]="#> b'{note}'"
BREAK_CASE[folder-docs]=validation_decorator
BREAK_FILE[name-validate-call]=pydantic/validate_call_decorator.py   # the package loads it by a name in a table
BREAK_FIND[name-validate-call]='Input built-in function'
BREAK_LINE[name-validate-call]='{note}'
BREAK_CASE[name-validate-call]=test_validate_call

# `make install` without pre-commit: the dev venv with every group and extra, pydantic-core built.
# fastgate's own pytest runner needs nothing in the checkout. The long config names fastgate's plugin.
repo_setup() {          # $1 = checkout, $2 = tool
  cd "$1" || return
  uv sync --frozen --all-groups --no-group pyodide-build --all-packages --all-extras
  [[ $2 != testmon ]] || uv run --frozen --with pytest-testmon python -c 'import testmon'
  if is_long "$2"; then install_config "$1" "$(config_name pydantic "$2")" fastgate_pytest_retries.py
  else install_config "$1" "$(config_name pydantic "$2")"; fi
}

tool_env() {            # $1 = tool, $2 = cache home
  is_fastgate "$1" && fastgate_env "$2"
  return 0
}

# Cold: drop pytest's cache, compiled bytecode and testmon's database; keep the venv.
make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home
  rm -rf "$2/.pytest_cache" "$2"/.testmondata* "$2/.coverage"
  find "$2/pydantic" "$2/tests" -name __pycache__ -type d -prune -exec rm -rf {} +
  rm -rf "${3:?}"/*
}

# The own command is `make test` without coverage: plain pytest over the repo's testpaths.
run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    pytest)   uv run --frozen pytest ;;
    testmon)  uv run --frozen --with pytest-testmon pytest --testmon ;;
    fastgate*) fastgate_run "$1" ;;
    *)         no_tool "$1" ;;
  esac
}

worktree_setup() {      # $1 = a new worktree, $2 = tool
  repo_setup "$1" "$2"
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  printf '%s\n' "$2/.pytest_cache" "$2/.testmondata" "$3"
}
