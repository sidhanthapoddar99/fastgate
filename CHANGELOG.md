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
- The installer shows its download as it goes. Run by a coding agent, it asks nothing and prints what it did.
- `fastgate setup` is a set of pages with a picture for each choice: the cores tests may use, the memory Rust builds may take against the whole machine, the space for stored passes (which can be turned off), the clean-up of old Rust builds, and the theme. Each page has a row to type your own value. Arrows, WASD, hjkl and the mouse all work, and Back returns to an earlier page. Its last page opens the live view.
- Old Rust builds are cleaned by two settings: `retention.old-builds-after-days` (0 turns it off, up to 30, default 2) and `retention.old-builds-keep`, the copies of a crate kept (1 to 32, default 8). The old `clean-old-builds = false` still loads as `old-builds-after-days = 0`, with a warning that names the new key.
- The live view (`fastgate tui`) starts in its menu: the arrows go through the pages, Enter goes into a page, whose arrows move its rows, and Esc comes back out. A click opens a page or selects a row, a second click opens it, and the wheel scrolls. Because the view takes the mouse, hold Shift to select text in it.

## 0.2.1

The first public release.

- Runs Rust, Go, pytest, Vitest, Jest, Bun, CTest and `dotnet test` targets, and any other command.
- An unchanged target answers from its last pass, also in another worktree. After an edit, Rust and Go run only what the edit can reach.
- `fastgate init` writes the config from the project.
- One queue shares the cores and memory between every run on the machine.
- `fastgate gate` runs lint, type checks and tests in one go.
- Files for Linux, macOS and Windows on x86_64 and arm64, and `install.sh`.
- An agent skill, as a Claude Code plugin and for other agents.
