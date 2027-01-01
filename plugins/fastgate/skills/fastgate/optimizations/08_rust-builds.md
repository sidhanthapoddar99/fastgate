# Rust: one build, and only the crates that an edit reaches

Most of a Rust run is building. Two traps cost it twice: settings that make another build of the same code, and settings that make fastgate run all crates.

## Every difference in settings is another build

```yaml
# slow .fastgate/boundaries/crates.yaml
paths: [crates/**, Cargo.toml, Cargo.lock]
language: rust
test:
  unit: {}
  api:
    packages: [api]
    features: [test-util]
  store:
    packages: [store]
    features: [test-util, fixtures]
```

Three groups, and three builds: Cargo compiles a package again for each set of features, and with it all packages that use it.

```yaml
# .fastgate/boundaries/crates.yaml
paths: [crates/**, Cargo.toml, Cargo.lock]
language: rust
test:
  unit: {}
```

For this, turn the features on where the tests are, in the package itself, so that no config needs them:

```toml
# crates/api/Cargo.toml
[dev-dependencies]
store = { path = "../store", features = ["test-util"] }
```

- When a feature must stay out of the plain tests, make one group with all special features and not one for each.
- `build-type`, `target-dir`, `env`, `wrap` and `recipes` also make a build of their own. Give all groups the same `build-type` in `.fastgate/languages/rust.yaml`, and the same `env` and `wrap` in the boundary or `fastgate.yaml`. (`flags` goes to the test binary, not Cargo.)
- `target-dir` switches the shared build folders off, so each worktree compiles the outside packages again. Write it only when something needs the build at a fixed path, and name a folder inside the checkout: then `ram.budget` still keeps its compiler files in RAM (`../references/06_queue-and-status.md` § Rust test builds in RAM on Linux).
- A `custom` or a recipe that calls `cargo` builds in a folder of its own and with Cargo's own settings. For another system or other flags use `lint.also` and not a `custom`:

```yaml
# .fastgate/boundaries/engine.yaml
paths: [crates/engine/**]
language: rust
lint:
  also:
    wasm: { platform: wasm32-unknown-unknown }
```

## Keep `unit` plain

Within a group of Rust tests only the packages run that an edit reaches. That holds for a group without `programs`, `only` and `except`. With `features: [store/test-util]`, Cargo builds all declared packages together to keep the same features. For a Rust source edit that reaches only `store`, fastgate runs its native tests and doctests and names the other doctest suites it left out in the check log. A custom rustdoc or an unidentified package keeps the full doctest set. Run the whole group by name when you want every suite.

These start the whole group, whatever they change:

| An edit in | Do |
|---|---|
| a non-`.rs` data file in the boundary or in `reads` | Cargo only maps `.rs` files to crates, so any other file runs every package in the group. Put tests that read busy data files in a group with `packages: [orders]` (or in their own boundary) |
| a recipe or a service of the group | name them only in the group that needs them |
| the `Cargo.toml` of the workspace, `Cargo.lock` | nothing. That is right |

## Fewer programs to link

Each file directly in `tests/` is a program of its own, which Cargo links after every edit of the package. Twenty files are twenty programs with the same code in them. One program with modules links once:

```text
crates/orders/tests/integration/main.rs      mod cancel; mod create; mod refund;
crates/orders/tests/integration/cancel.rs
crates/orders/tests/integration/create.rs
crates/orders/tests/integration/refund.rs
```

An edit in a package also links the test programs of every package that depends on it. Tests that don't use the edited code can live beside theirs: `12_tests-that-keep-their-pass.md` § Rust: tests where their code is.

`references/15_test-speed.md` § Rust builds that write less has the settings for `Cargo.toml` that make each program smaller.

## Prove it

- `fastgate analyze run <ID>`: how long was `built`, and for how many groups? A second run after a small edit must build once.
- Edit one leaf crate, and look at how many tests ran: those of the crate and of the ones that use it.
