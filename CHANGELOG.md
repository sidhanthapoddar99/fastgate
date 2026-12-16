# Changelog

## 0.3.0

**This release changes the config, and a 0.2 config no longer loads.**

- A project now needs a `fastgate.toml`. Without one, every command except `init`, `help` and `version` stops with exit 2 and names `fastgate init`.
- Each test target names one boundary: a named group of project paths, declared as `[boundary.<name>]` with `paths`, and named in the target as `boundary = "<name>"`. A 0.2 config has no boundaries, so 0.3.0 refuses it with FG2047 and says what to add. `fastgate init` writes boundaries from the project's layout, and `fastgate help config-files` shows the shape.

What boundaries give you:

- An edit runs the tests of the boundaries that hold the changed path, and of the boundaries that use them. An edit outside every boundary, or to a README or other docs inside one, runs nothing and keeps the stored passes.
- `fastgate run <boundary or target>…` runs those, and `fastgate run --all` runs every test target.
- While tests run, fastgate notes the files they open. An ignored file a test read counts toward reuse by its content. A project file read outside the test's boundary stores no pass, and FG2048 names the file, so you can add it to the boundary's `paths` or the target's `reads`.
- A generated file that a test rewrites with the same bytes no longer stops a pass from being stored.
- On Windows, a checkout that turns line endings into CRLF reuses passes as an LF checkout does.

Also:

- A test that runs out of memory no longer takes fastgate's cleanup with it: the kernel now picks the test's processes before fastgate's own launcher.

## 0.2.1

The first public release.

- Runs Rust, Go, pytest, Vitest, Jest, Bun, CTest and `dotnet test` targets, and any other command.
- An unchanged target answers from its last pass, also in another worktree. After an edit, Rust and Go run only what the edit can reach.
- `fastgate init` writes the config from the project.
- One queue shares the cores and memory between every run on the machine.
- `fastgate gate` runs lint, type checks and tests in one go.
- Files for Linux, macOS and Windows on x86_64 and arm64, and `install.sh`.
- An agent skill, as a Claude Code plugin and for other agents.
