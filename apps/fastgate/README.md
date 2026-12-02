# fastgate (the program)

The `fastgate` command-line program: one Cargo workspace, one crate per job.

| Crate | Package | Job |
|---|---|---|
| `crates/cli` | `fastgate` | the binary: commands, help, JSON output, exit codes |
| `crates/diag` | `fastgate-diag` | one error type: stable code, cause, location, next command, exit class |
| `crates/config` | `fastgate-config` | project and global config into the typed model, with precedence and sources |
| `crates/git` | `fastgate-git` | changed paths, merge bases, blob IDs |
| `crates/select` | `fastgate-select` | pure: the rule model, the path matcher, selection with reasons |
| `crates/home` | `fastgate-home` | the `~/.fastgate` layout, its `VERSION`, atomic writes, the SQLite store |

## Run it on the host

From this folder, with the toolchain that `rust-toolchain.toml` pins (Rust 1.100.1 with clippy and rustfmt):

```sh
cargo run -p fastgate -- --version
cargo build --release          # target/release/fastgate
```

It reads no environment keys yet.

## Test it

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings -D clippy::cognitive_complexity
cargo test
```

`cargo nextest run` runs the same tests with cargo-nextest.
