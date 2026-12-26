# fastgate-lang-go

Holds everything fastgate knows about Go, behind the run crate's `Language` hook, so the run crate never names Go.

## Public API

| Item | What it gives |
|---|---|
| `Go` | the run's `Language` for Go targets: the `go test` runner, and the build cache and link folder a target's environment gets before its launcher is made. `Go::new` takes the project's two folders in fastgate's home, each made only when a target asks for it. A run that reuses nothing compiles every package of a target again when one has cgo or assembly files, because Go does not key the headers those read from other folders. The CLI registers it |
| `Folder` | the type of such a folder's maker |
| `cache::Source` | where a target's Go build cache comes from (the target's `GOCACHE`, the inherited one, or the shared one), why, and the folder it names on disk |
| `cache::trimpath::Trimpath` | whether `go test` runs with `-trimpath`, from the target's setting and `GOFLAGS`, and why |

## How a target runs

One `go test -json` runs the whole target on a first run. On later runs the two sets of packages can run side by side under the same guard. Each command gets part of the target's threads through `GOMAXPROCS`. The cases are the ones that Go's streams say ran. Each package that started needs one final event, a case with no end in a passed package is a fault, and a failed package needs a failed case or a failed build. A target in which no case ran cannot pass.

Go answers an unchanged package from its saved result. Two parts decide whether the answer stands:

| Part | What it finds |
|---|---|
| `wide` | packages whose tests can read a file that Go does not see them read, from `go list -deps -test` and their own source. Where the group can split, `runner/beside` uses Go's matches to run these packages once with `-count=1` while Go checks the others. Otherwise the question runs beside the tests and packages whose saved results do not stand run again afterwards |
| `trust` | a file that changed while the tests ran, and a file that changed with its size and time kept, from the files Git lists before and after. Later runs then carry a `-skip` pattern that matches no test, so Go finds none of the earlier results |

Go finds a result by the list of files that the test program opened when it last ran, and worktrees that build the same program with `-trimpath` share the one place of that list. The list of another run rarely leads to a result, so `lists` keeps a copy of the index entries that lead to the lists of a checkout's own runs, beside its mark in Go's cache. It puts them back before the next run where another checkout replaced them. Go still compares every file on the list.

A run that reuses nothing, a run of one exact case and a target with a wrapper always use `-count=1`.

## Depends on

- `fastgate-run`, for the `Language` trait this crate fills, the runner contract, the case results and the thread width a target is given.
- `fastgate-workspace`, for the typed run config: `Run`, `RunKind` and `GoTest`.
- `fastgate-diag`, for the diagnostics a run reports.
- serde and serde_json read Go's JSON test stream and package list.
- sha2 names a module's folder and the state of its files.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-lang-go`). The end-to-end tests of Go runs are the CLI's, in `crates/interface/cli/tests/runners/go.rs`, which drive the real Go toolchain.
