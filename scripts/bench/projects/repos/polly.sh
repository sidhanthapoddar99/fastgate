# repos/polly.sh — App-vNext/Polly, a C# solution with five xUnit v3 test projects on three frameworks.
source "$(dirname "${BASH_SOURCE[0]}")/_common.sh"

REPO=polly
URL=https://github.com/App-vNext/Polly.git
COMMIT=8c62032728ca06347daea183d1b45792cbf47216   # 8.9.1; global.json pins SDK 10.0.403
LANGUAGE="C#"
TOOLS=(dotnet fastgate)
LEAF=test/Polly.RateLimiting.Tests/RateLimiterConstantsTests.cs   # one test project; nothing references it
SHARED=src/Polly.Core/Utils/Guard.cs       # Polly.Core, which every other project references
COMMENT='//'
# The project makes every analyzer warning an error, so an added line turns them off first.
CODE_EDIT='#pragma warning disable
internal static class FastgateBench { internal const string Note = "{note}"; }'
BREAKS=(reference-ratelimiter)
# A constant of one library. A module initializer would not compile for its oldest framework.
BREAK_FILE[reference-ratelimiter]=src/Polly.RateLimiting/RateLimiterConstants.cs
BREAK_FIND[reference-ratelimiter]='DefaultPermitLimit = 1000'
BREAK_LINE[reference-ratelimiter]='DefaultPermitLimit = 1001'
BREAK_CASE[reference-ratelimiter]='RateLimit|PermitLimit'

# Set at load, because the runner calls make_cold and after_sample without tool_env.
export DOTNET_ROOT="$HOME/.dotnet" DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 PATH="$HOME/.dotnet:$PATH"

# The repo's pinned SDK, and the older runtimes its tests also target. Nothing is installed by fastgate.
sdk() {                 # $1 = checkout
  command -v dotnet >/dev/null && dotnet --list-sdks | grep -F -- "$(jq -r .sdk.version "$1/global.json")" >/dev/null && return
  dotnet-install.sh --jsonfile "$1/global.json" --install-dir "$DOTNET_ROOT"
  dotnet-install.sh --channel 9.0 --runtime dotnet --install-dir "$DOTNET_ROOT"
  dotnet-install.sh --channel 8.0 --runtime dotnet --install-dir "$DOTNET_ROOT"
}

repo_setup() {          # $1 = checkout, $2 = tool
  cd "$1" || return
  sdk "$1"
  dotnet restore Polly.slnx
  install_config "$1" "$(config_name polly "$2")"
}

tool_env() {            # $1 = tool, $2 = cache home
  is_fastgate "$1" && fastgate_env "$2"
  return 0
}

make_cold() {           # $1 = tool, $2 = checkout, $3 = cache home; the restore is part of the setup
  dotnet build-server shutdown > /dev/null 2>&1 || true
  rm -rf "$2/artifacts" "${3:?}"/*
  (cd "$2" && dotnet restore Polly.slnx > /dev/null)
}

run_tool() {            # $1 = tool, $2 = checkout
  cd "$2" || return
  case $1 in
    dotnet)     dotnet test --solution Polly.slnx --configuration Release --max-parallel-test-modules 8 ;;
    fastgate*)  fastgate_run "$1" ;;
    *)          no_tool "$1" ;;
  esac
}

# MSBuild and the C# compiler leave servers behind, which would hold memory during the next sample.
after_sample() { dotnet build-server shutdown > /dev/null 2>&1 || true; }

worktree_setup() { repo_setup "$1" "$2"; }

disk_paths() { printf '%s\n' "$2/artifacts" "$3"; }
