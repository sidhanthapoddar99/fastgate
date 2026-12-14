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
fastgate init     # finds your tests and writes fastgate.toml and .fastgate/
fastgate run      # runs them
fastgate run      # nothing changed, so it answers at once
```

### Teach your coding agent

The fastgate skill tells an agent how to set up fastgate, prove a change and read a failure.

Claude Code, in a session:

```text
/plugin install fastgate --marketplace sidhanthapoddar99/fastgate
```

Codex, Cursor, Gemini CLI, Antigravity and others:

```sh
npx skills add sidhanthapoddar99/fastgate --skill fastgate
```

That adds it to the current project. `-g` adds it for all your projects, and `npx skills update fastgate` updates it. You can also copy [`skills/fastgate/`](skills/fastgate/) into your agent's skill folder. Then ask your agent: *"Set up fastgate in this project."*

## Numbers

fastgate against each language's own test command, on real open source projects.

| Project | Language | Against | Nothing changed | Small edit | Shared code edited | New worktree | Four worktrees at once | First run |
|---|---|---|---|---|---|---|---|---|
| [ruff](https://github.com/astral-sh/ruff) | Rust | `cargo test` | **184×** | **22×** | 35% slower | **30×** | – | 11% slower |
| a private app, 17 crates | Rust | `cargo test` | **188×** | **23×** | **2.4×** | **23×** | **22×** | **36% faster** |
| [prometheus](https://github.com/prometheus/prometheus) | Go | `go test` | **6.5×** | 25% slower | ≈ | **42% faster** | **15% faster** | ≈ |
| [pydantic](https://github.com/pydantic/pydantic) | Python | `pytest` | **412×** | **3.4×** | **3.3×** | **3.1×** | 32% slower | **2.3×** |
| [elysia](https://github.com/elysiajs/elysia) | TypeScript | `bun test` | **37×** | **2.2×** | **2.2×** | **44% faster** | – | **2.2×** |
| [vite](https://github.com/vitejs/vite) | TypeScript | `vitest run` | **16×** | 21% slower | 24% slower | 26% slower | – | 13% slower |
| [metro](https://github.com/facebook/metro) | JavaScript | `jest` | **141×** | ≈ | 4% slower | 5% slower | 40% slower | ≈ |
| [Polly](https://github.com/App-vNext/Polly) | C# | `dotnet test` | **535×** | 4% slower | 6% slower | ≈ | 52% slower | **4% faster** |
| [mbedtls](https://github.com/Mbed-TLS/mbedtls) | C | `ctest` | **124×** | ≈ | **6% faster** | ≈ | 51% slower | ≈ |
| [abseil](https://github.com/abseil/abseil-cpp) | C++ | `ctest` | **217×** | ≈ | **7% faster** | **10% faster** | – | **8% faster** |

**×** is how many times faster fastgate is. Under 2×, the table gives the time saved or added: **44% faster** takes 44% less time, and 12% slower takes 12% more. **≈** is within 3%.

<details>
<summary>The seconds behind the table</summary>

Each cell is the project's own command, then fastgate, in seconds.

| Project | Language | Against | Nothing changed | Small edit | Shared code edited | New worktree | Four worktrees at once | First run |
|---|---|---|---|---|---|---|---|---|
| [ruff](https://github.com/astral-sh/ruff) | Rust | `cargo test` | 46.1 → 0.25 | 46.2 → 2.1 | 96.2 → 130 | 298 → 10.0 | – | 292 → 324 |
| a private app, 17 crates | Rust | `cargo test` | 54.5 → 0.29 | 56.3 → 2.4 | 64.6 → 27.0 | 211 → 9.0 | 779 → 34.7 | 211 → 135 |
| [prometheus](https://github.com/prometheus/prometheus) | Go | `go test` | 3.6 → 0.56 | 7.5 → 9.4 | 103 → 101 | 97.9 → 56.8 | 274 → 232 | 175 → 176 |
| [pydantic](https://github.com/pydantic/pydantic) | Python | `pytest` | 74.1 → 0.18 | 74.3 → 21.6 | 74.1 → 22.2 | 90.0 → 28.9 | 95.3 → 125 | 89.5 → 39.6 |
| [elysia](https://github.com/elysiajs/elysia) | TypeScript | `bun test` | 3.5 → 0.10 | 3.5 → 1.6 | 3.5 → 1.6 | 3.4 → 1.9 | – | 3.6 → 1.6 |
| [vite](https://github.com/vitejs/vite) | TypeScript | `vitest run` | 3.3 → 0.20 | 3.3 → 4.0 | 3.3 → 4.2 | 3.9 → 4.9 | – | 3.9 → 4.4 |
| [metro](https://github.com/facebook/metro) | JavaScript | `jest` | 12.7 → 0.09 | 12.8 → 13.2 | 12.7 → 13.2 | 19.8 → 20.7 | 58.3 → 81.9 | 19.7 → 20.0 |
| [Polly](https://github.com/App-vNext/Polly) | C# | `dotnet test` | 37.5 → 0.07 | 39.9 → 41.6 | 102 → 108 | 107 → 106 | 288 → 437 | 115 → 110 |
| [mbedtls](https://github.com/Mbed-TLS/mbedtls) | C | `ctest` | 13.6 → 0.11 | 13.6 → 14.1 | 26.2 → 24.7 | 27.0 → 26.9 | 71.9 → 108 | 27.2 → 27.5 |
| [abseil](https://github.com/abseil/abseil-cpp) | C++ | `ctest` | 21.7 → 0.10 | 24.5 → 25.0 | 223 → 207 | 236 → 212 | – | 232 → 212 |

</details>

**How it was measured.** One EC2 m7a.2xlarge (8 cores, 32 GB), December 2026, with fastgate's default settings and one change: it may use all 8 cores, as the other commands do. By default it keeps a quarter of them free. Most cells are the middle of two to six runs. The first run, the new worktree and the four worktrees are often one run each, so read a difference of a few percent there as no difference. The versions were 0.1.284 to 0.2.1. fastgate builds Rust tests without debug info by default, and that is a large part of the gain on the private app's first run and shared edit. The scripts are in [`scripts/bench/`](scripts/bench/).

**Where it does not help:**

- **The first run** builds and tests everything, so it often takes about as long as your own command.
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
| `fastgate init` | Writes `fastgate.toml` from your project, and a `.fastgate/` folder for suites that run by name |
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
- [The guide](skills/fastgate/SKILL.md) covers setup, caching, the queue and CI. `fastgate --skill` prints a one-page version for your agent.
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
