# Changelog

## 0.2.1

The first public release.

- Runs Rust, Go, pytest, Vitest, Jest, Bun, CTest and `dotnet test` targets, and any other command.
- An unchanged target answers from its last pass, also in another worktree. After an edit, Rust and Go run only what the edit can reach.
- `fastgate init` writes the config from the project.
- One queue shares the cores and memory between every run on the machine.
- `fastgate gate` runs lint, type checks and tests in one go.
- Files for Linux, macOS and Windows on x86_64 and arm64, and `install.sh`.
- An agent skill, as a Claude Code plugin and for other agents.
