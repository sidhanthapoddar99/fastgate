# Cache and run retention

Selected lint, typecheck and test targets run fresh by default. A Rust test
target with `cache-inputs = "declared"` reuses its verified pass when its inputs
have not changed, unless `--no-cache` is given. mypy alone can keep a cache of
its own, when `[python.typecheck.mypy] incremental` is on.

`cache-inputs = "never"` makes one target run every time. `[cache] reuse = false`
does that for the whole project, as `--no-cache` does for one run, and `--cache`
does not override it. `reuse = true` and `"whole"` act alike today: both reuse only
the pass of a whole target. Written in a config file, either one also turns on the
passes of every other runner, as `--cache` does for one run. The unwritten default
reuses the passes of Rust targets alone.

## Declared inputs (`cache-inputs = "declared"`)

Setting `cache-inputs = "declared"` promises that a target reads nothing in the
checkout outside its packages, `reads` and `owns`. fastgate checks that promise
against the files the compiler and build scripts actually read:

- Any first-party file the compiler or a build script read outside the target's
  declared inputs (such as a root `README.md`, a gitignored generated file, or
  `.git/HEAD`) is stamped onto the pass record by its compile-time content hash,
  so no `reads` entry is needed for compiled files; editing or removing any such
  file prevents reuse. A file outside the checkout binds that pass to the
  checkout that built it, and private paths store only their hash.
- A symlink to a folder inside a package brings the files behind it in as inputs
  of that package, also those read only while tests run. Only files that Git
  tracks or would add count, as in the package itself. A symlink that leads
  outside the checkout prevents storing a pass and names the link.
- A folder that a build script or a proc macro watches is stamped as a whole:
  every name, file and link below it, gitignored ones too. No pass is stored
  when such a folder holds more than 10,000 files, a `.git` folder or the build
  output, or when it no longer holds what the build read from it, for example
  because a test or the build script itself wrote into it.
- A variable that a build script watches, or that a first-party crate reads with
  `env!` or `option_env!`, prevents storing a pass when the pass key leaves it
  out, such as `OLDPWD`, `TMPDIR` or `CARGO_BUILD_JOBS`. The reason names the
  variable. A registry or vendored crate that reads such a variable is not
  checked: use `--no-cache` after you change it.
- A compiler wrapper, a `rustdoc` or a test `runner` that a Cargo config or the
  environment names is an input: editing the program prevents reuse.
- A file that a test opens while it runs, outside its packages and through no
  symlink, cannot be seen by the compiler and stays the user's promise to list
  in `reads`.

List these in `reads` too, because neither Cargo nor the compiler names them to
fastgate:

- a file that only documentation tests read, when it is outside the package or
  Git ignores it, such as a `README.md` behind `#[cfg(doctest)]` or a file that
  a documentation test includes;
- a file in the checkout that the build script of a registry or vendored package
  watches. This helps only when an edit also moves the file's modification time.
  After an edit that keeps the old time, Cargo does not run that script again,
  and a wrong pass can be stored. Run `touch` on the file before the next run.

## Rust stale-build guard

Cargo relies on file modification times to decide whether a crate is fresh. When
a Rust test build or Clippy check runs, fastgate records the exact contents and
compiler version each first-party unit was built from and checks every unit
Cargo calls fresh against disk, forcing a single rebuild of any unit that does
not match.

Accepted trade-offs:

- First-party crates compiled by plain `cargo` outside fastgate, or brought in
  with a copied checkout, have no fastgate record yet and are compiled once more
  on the first fastgate run.
- Cargo's own blind spots stay, and `reads` does not help, because Cargo would
  not build again either:
  - any file that a build script reads, or a prebuilt library that it links, with
    no `rerun-if-changed` line for it. Add the line. Only a script that prints no
    such line at all has its package's files watched, without those Git ignores;
  - a proc macro that reads a file without telling the compiler about it;
  - a vendored package's source edited by hand. Use a `[patch]` path instead;
  - a new `foo/mod.rs` beside `foo.rs`, which the compiler refuses only when it
    next builds the crate.

## Retention

`fastgate cache status` lists retained ordinary results, cache history and run
artifacts. Use `--json` for the structured output. `fastgate cache prune`
previews which entries are beyond retention. Add `--apply` to perform the sweep.

Both also show the project's build lanes (`[rust.test] share-builds`), which
linked Git worktrees fill by default. A lane that no run took for 30 days goes
away by itself: at its end, every `fastgate run` removes such lanes of all
projects. This is the time after which logs go, and no setting changes it. A
prune removes every lane that no run holds, whatever its age. Both also remove
what is left of a removal that was stopped. The next run fills a new lane. A
lane heals itself: the next run removes what Cargo
did not make there, what changed after Cargo made it, and the builds of
checkouts that are gone.

Set `max-pass-bytes` under `[retention]` in the fastgate home's
`fastgate.toml`. Limits apply per project and prune older entries first.
`max-trace-bytes` limits the notes kept beside the passes, such as why a target
last ran fresh. Logs in a custom directory follow that directory's own retention.
