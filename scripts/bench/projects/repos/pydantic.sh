# repos/pydantic.sh — pydantic/pydantic, a Python package (with its Rust core built at setup).
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=pydantic
URL=https://github.com/pydantic/pydantic.git
COMMIT=25159a92911c8460af656975e2605d969cd2d0bc
TOOLS=(pytest fastgate fastgate-nocache testmon)   # pytest-xdist cannot run pydantic's suite
LEAF=pydantic/experimental/pipeline.py     # the experimental pipeline API; only its own tests import it
SHARED=pydantic/_internal/_repr.py         # repr helpers, imported by about 20 modules of the package
COMMENT='#'

# `make install` without pre-commit: the dev venv with every group and extra, pydantic-core built.
repo_setup() {          # $1 = checkout
  cd "$1" || return
  uv sync --frozen --all-groups --no-group pyodide-build --all-packages --all-extras
  uv run --frozen --with pytest-testmon python -c 'import testmon'
  install_config "$1" pydantic fastgate_pytest_retries.py   # fastgate's pytest plugin with retry counts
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
    fastgate|fastgate-nocache) fastgate_run "$1" ;;
  esac
}

worktree_setup() {      # $1 = a new worktree
  repo_setup "$1"
}

disk_paths() {          # $1 = tool, $2 = checkout, $3 = cache home
  printf '%s\n' "$2/.pytest_cache" "$2/.testmondata" "$3"
}
