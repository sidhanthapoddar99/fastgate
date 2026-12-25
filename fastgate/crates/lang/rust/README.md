# fastgate-lang-rust

Holds everything fastgate knows about Rust and Cargo, behind the hooks the run and lint crates own, so neither of them names Rust.

## Public API

| Module | What it gives |
|---|---|
| `language` | `Rust`: the run's `Language` (the Rust runner, the per-case memory, the compiler job limit, the doc-test case IDs and the Cargo variables a run inherits or hides from its cases) and `Builds` (where a run's Cargo outputs go), and lint's `Language` for Clippy and rustfmt. The CLI registers it with both |
| `metadata` | the one `cargo metadata` reader: `Query`, the words that ask for it, and one view per caller (`graph`, `lint`, `runner`) that requires only the fields that caller reads; `proof`, the state of the files an answer rests on |
| `cargo` | the crate graph a change reaches: `widen`, `scope_changed`, `rust_build`, `scoped_runs` and `Scopes`; `Widen`, which widens several rungs' plans from one snapshot of changes with one `cargo metadata` call per manifest; `answers` and `receive`, which hand Cargo's full answers to the workers of the same command, where each is taken only while its proof holds; `hints`, the advisory hints for packages with several integration-test binaries |
| `runner` | `RustRunner`, which builds and lists libtest harnesses and runs one process per case; `is_doc` and `ids`, the case IDs it gives |
| `builds` | `placement`, `cargo_command`, `native`, `disk_paths` and `output_env`: Cargo's own output layout, a RAM target directory or a build lane, and the paths a run's outputs reach. `lane` holds the build lanes, the Cargo build folders in fastgate's home that a project's checkouts take turns on: `Checkout::of` says why one cannot share, `Lanes` takes, lists and cleans them. `old` removes the versions in Cargo's incremental folders that no build wrote for two days, under Cargo's own locks. `turn` opens the run's table for Cargo's builds and tells the running one of its jobs. The CLI decides who shares: linked Git worktrees, unless `[rust.test] share-builds` says otherwise |
| `jobs` | `limit`, the `CARGO_BUILD_JOBS` a lease's memory can fund, and `CASE_BYTES`, the memory one Rust case is planned at |
| `jobserver` | the words before a Cargo call that open the pipe with its job tokens, so its build gets wider and narrower while it runs; `builds::turn` puts the tokens in |
| `clippy` | `run`, the Clippy check of a unit's selected packages, and `report`, the reader of Cargo's JSON messages |
| `rustfmt` | `run`, the rustfmt check with the edition Cargo would give each source, and `report`, the reader of its output |
| `inputs` | `watch` and `clippy_inputs`: the Cargo, Clippy and rustfmt configs a unit reads |
| `toolchain` | `home`, Cargo's home, and `launch`, the exact toolchain `rust-toolchain.toml` pins, which a lint tool runs from |
| `lint` | the command lines, exit codes and version records of Clippy and rustfmt |

## Depends on

- `fastgate-run`, for the `Language` and `Builds` traits this crate fills, the runner contract and the case launcher.
- `fastgate-queue`, for the run's table, where each case and each build takes its threads and its memory, and `fastgate-schedule`, for what they ask of it.
- `fastgate-lint`, for its `Language` and `Toolchain` traits, the tool invocation and the lint build folder Clippy writes into.
- `fastgate-workspace`, for the typed run and check config: `RunKind`, `RustBuild`, `RustTest`, `Tool` and `Unit`.
- `fastgate-exec`, for the bounded capture session `cargo metadata` runs under during selection, its output limit and the captured output a lint tool returns.
- `fastgate-diag`, for diagnostics, findings and evidence.
- `fastgate-base`, for safe file reads of manifests and sources.
- serde, serde_json and toml read Cargo's JSON and the manifests and configs; sha2 names the RAM target namespace and the Clippy build folder; rustc-stable-hash computes the hash of the workspace manifest's path that Cargo's build-directory template uses; proc-macro2 splits Rust files into tokens and syn reads the module declarations among them, for Clippy coverage; rustix opens manifests beneath the project root on Linux, for the hints.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-lang-rust`). The end-to-end tests of Rust runs and of Clippy and rustfmt units are the CLI's, in `crates/interface/cli/tests/`, which drive a fake Cargo.

Use `case-prefixes = ["api::", "storage::read::"]` with an explicit native harness selection to run complete modules. Paths start at the root of the harness and cannot overlap. Each must match a case eligible under `run-ignored` before a user filter narrows the run. The runner verifies the whole inventory before starting any selected case.
