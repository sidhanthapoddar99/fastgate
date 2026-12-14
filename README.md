<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo-light.svg" width="200" alt="A falcon in flight, the fastgate logo">
  </picture>
</p>

<h1 align="center">fastgate</h1>

<p align="center">
  <em>Tests that already passed don't run again.</em>
</p>

<p align="center">
  <a href="https://github.com/sidhanthapoddar99/fastgate/releases"><img src="https://img.shields.io/github/v/release/sidhanthapoddar99/fastgate?style=flat-square&color=257de0&label=release" alt="Release"></a>
  <img src="https://img.shields.io/badge/runs%20on-Linux%20%C2%B7%20macOS%20%C2%B7%20Windows-257de0?style=flat-square" alt="Linux, macOS and Windows">
  <img src="https://img.shields.io/badge/x86__64%20%C2%B7%20arm64-257de0?style=flat-square" alt="x86_64 and arm64">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-257de0?style=flat-square" alt="MIT license"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/ruff-dark.svg">
    <img src="assets/ruff-light.svg" width="880" alt="Seconds to test ruff, cargo test against fastgate. Nothing changed: 46 s against 0.25 s. One small edit: 46 s against 2.1 s. New worktree: 298 s against 10 s. First run with nothing built: 292 s against 324 s.">
  </picture>
</p>

fastgate runs your project's tests, linters and type checks with the tools you already use, and skips what your change cannot affect. One command covers Rust, Go, Python, JavaScript, TypeScript, C, C++ and C#. It is built for coding agents that work in many worktrees on one machine, and it works just as well for one person.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh
```

It picks the file for your system, checks its SHA-256 and puts one program in `~/.local/bin`. Run it again to update. On Windows, run it in Git Bash. [More ways to install](#other-ways-to-install).

Then, in your project:

```sh
fastgate init     # finds your tests and writes fastgate.toml
fastgate run      # runs them
fastgate run      # nothing changed, so it answers at once
```

## Numbers

fastgate against each language's own test command, on real open source projects.

@@TABLE@@

**×** is how many times faster fastgate is. Under 2×, the table gives the change in time: **−44%** takes 44% less time, **+12%** takes 12% longer. **≈** is within 3%.

<details>
<summary>The seconds behind the table</summary>

Each cell is the project's own command, then fastgate, in seconds.

@@SECONDS@@

</details>

**How it was measured.** One EC2 m7a.2xlarge (8 cores, 32 GB), December 2026, with fastgate's default settings. Most cells are the middle of two to six runs. The first run, the new worktree and the four worktrees are often one run each, so read a difference of a few percent there as no difference. The versions were 0.1.284 to 0.2.0. The scripts are in [`scripts/bench/`](scripts/bench/).

**Where it does not help:**

- **The first run** builds and tests everything, so it takes about as long as your own command.
- **After an edit, only Rust and Go run just what the edit can reach.** The other languages run the whole target again. pytest and Bun still finish sooner, because fastgate spreads their files over the cores. If your tool can pick the related tests itself, as `vitest --changed` does, that is faster there today.
- **Four worktrees at once** run one after another, which keeps the machine inside its memory. Some tools finish sooner side by side.

## Why you can trust a skip

A fast wrong answer is worse than a slow one. So fastgate reuses a pass only when it can show that nothing the tests read has changed:

- **Everything counts:** your files, the tools and their versions, the settings and the environment.
- **It looks twice.** The inputs are checked again after the run. If a file changed meanwhile, no pass is kept.
- **It checks itself.** About one run in a hundred runs a skipped test anyway and compares.
- **Unsure means run.** Tests that use Docker, SSH or something outside the project always run.
- **"Could not run" is never green.** It has its own exit code, 3.

`fastgate why <target>` says why a test ran or was skipped, and `--no-cache` runs everything.

## What you get

| | |
|---|---|
| **One command for every language** | `cargo test`, `go test`, pytest, Vitest, Jest, Bun, CTest and `dotnet test`, each run with your project's own tool. Anything else runs as a plain command. |
| **Passes that travel** | A new worktree, another branch or a reverted change reuses the passes you already have. |
| **One queue for the machine** | Ten agents can start tests at the same time. fastgate shares out the cores and memory, so none of them crashes the others. |
| **Lint and type checks** | rustfmt, Clippy, Ruff, Oxlint, tsc, mypy and more. `fastgate gate` runs lint, type checks and tests in one go. |
| **A fresh database for each test** | One shared PostgreSQL server, and a clean copy for every test case. |
| **Made for coding agents** | `--json` on every command, an error code with a next step for every failure, and `fastgate --skill`, a guide the agent can read. |
| **A live view** | `fastgate tui` shows what runs, what failed and why, and what is slow. |

## A run

```console
$ fastgate run
fastgate run: green · 3 targets · 3 cases · 5.0s

$ fastgate run
fastgate run: green · 3 targets · 3 cases · reused from the last pass, nothing ran, `--no-cache` runs fresh · 85ms

$ fastgate run --changed HEAD          # after breaking one Go function
fastgate run: red · 1 of 1 target failed · 1 case, 1 failed · 597ms
✗ go-svc example.com/svc TestAdd svc/svc_test.go:7 svc_test.go:7: bad
```

The commands you need most:

| Command | What it does |
|---|---|
| `fastgate init` | Writes `fastgate.toml` from your project |
| `fastgate run` | Runs every test that has no valid pass |
| `fastgate run --changed main` | Runs only what your branch can affect |
| `fastgate gate` | Lint, type checks and tests for your uncommitted changes |
| `fastgate why <target>` | Says why a target ran or was skipped |
| `fastgate tui` | Shows the machine live |

A `fastgate.toml` is short. `init` writes it, and you can edit it:

```toml
[target.core]
runner = "rust"
packages = ["core"]

[target.web]
runner = "bun"
cwd = "web"

[target.docs]
runner = "command"
command = ["sh", "scripts/check-docs.sh"]
```

## Other ways to install

```sh
# a certain version, or another folder
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh -s -- --version 0.2.1 --to ~/bin

# from source
git clone https://github.com/sidhanthapoddar99/fastgate.git
cd fastgate/fastgate && cargo build --release --locked
```

You can also take a file from the [releases](https://github.com/sidhanthapoddar99/fastgate/releases) and check it against `SHA256SUMS`.

| System | x86_64 | arm64 | State |
|---|---|---|---|
| Linux, glibc 2.28 or newer | ✓ | ✓ | Used every day. Needs a systemd user session, as a normal login has |
| macOS 13 or newer | ✓ | ✓ | New. Each release is tried on a real Mac |
| Windows 10 or newer | ✓ | ✓ | New. Each release is tried on a real Windows |

fastgate also needs Git, and your project's own tools on `PATH`. It sends nothing anywhere: passes and logs stay in `~/.fastgate`.

## Documentation

- `fastgate help` explains every command, and `fastgate explain <code>` every error.
- [The guide](skills/fastgate/SKILL.md) covers setup, caching, the queue and CI. `fastgate --skill` prints it for your agent.
- [An example config](skills/fastgate/templates/monorepo/fastgate.toml) for a monorepo.

fastgate is young. Expect changes before 1.0, and please [report](https://github.com/sidhanthapoddar99/fastgate/issues) what breaks.

## Next

- Rerun only the related tests with Vitest, and only the affected programs with CTest.
- Several runs side by side when the machine has room.
- A cache shared between machines and CI.
- Unity tests.

## Contributing

Bug reports and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) says how to build and test. Please report a security problem [in private](SECURITY.md).

## License

[MIT](LICENSE)
