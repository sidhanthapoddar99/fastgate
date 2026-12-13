# fastgate-lang-go

Holds everything fastgate knows about Go, behind the run crate's `Language` hook, so the run crate never names Go.

## Public API

| Item | What it gives |
|---|---|
| `Go` | the run's `Language` for Go targets: the `go test` runner, and the build cache a target's environment gets before its launcher is made. `Go::new` takes the project's shared cache folder in fastgate's home, made only when a target asks for it. A run that reuses nothing compiles every package of a target again when one has cgo or assembly files, because Go does not key the headers those read from other folders. The CLI registers it |
| `SharedCache` | the type of that shared cache folder's maker |
| `cache::Source` | where a target's Go build cache comes from (the target's `GOCACHE`, the inherited one, or the shared one), why, and the folder it names on disk |
| `cache::trimpath::Trimpath` | whether `go test` runs with `-trimpath`, from the target's setting and `GOFLAGS`, and why |

The runner lists top-level tests, examples and fuzz targets with `go test -list`, runs them with `go test -json`, and checks Go's stream against that list: each package needs one final event, and a failed package needs a failed case.

## Depends on

- `fastgate-run`, for the `Language` trait this crate fills, the runner contract, the case results and the thread width a target is given.
- `fastgate-workspace`, for the typed run config: `Run`, `RunKind` and `GoTest`.
- `fastgate-diag`, for the diagnostics a run reports.
- serde and serde_json read Go's JSON test stream.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-lang-go`). The end-to-end tests of Go runs are the CLI's, in `crates/interface/cli/tests/runners/go.rs`, which drive the real Go toolchain.
