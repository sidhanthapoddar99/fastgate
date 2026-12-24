<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark-border.svg">
    <img src="assets/logo-light-border.svg" width="200" alt="A falcon in flight, the fastgate logo">
  </picture>
</p>

<h1 align="center">fastgate</h1>

<p align="center">
  <em>The testing layer for coding agents.</em>
</p>

<p align="center">
  <a href="https://github.com/sidhanthapoddar99/fastgate/releases"><img src="https://img.shields.io/github/v/release/sidhanthapoddar99/fastgate?style=flat-square&color=257de0&label=release" alt="Release"></a>
  <img src="https://img.shields.io/badge/runs%20on-Linux%20%C2%B7%20macOS%20%C2%B7%20Windows-257de0?style=flat-square" alt="Linux, macOS and Windows">
  <img src="https://img.shields.io/badge/x86__64%20%C2%B7%20arm64-257de0?style=flat-square" alt="x86_64 and arm64">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-257de0?style=flat-square" alt="MIT license"></a>
</p>

Today's test tools were built for one person in one checkout. You ran a few tests, read the output, and let a CI server run the rest later.

Now coding agents write the code. Many work at once, each in its own worktree, and each one tests after every edit. Changes arrive by the dozen. The tests run where the agents work, and no person watches each run.

Old test tools break under that. The same tests run again and again in every checkout, runs fight over one machine's cores and memory, and the output is written for human eyes. Worst of all, a green that is not true sends an agent straight down the wrong path.

fastgate is the testing layer for this way of working. It runs your project's tests, linters and type checks with the tools you already use, across Rust, Go, Python, JavaScript, TypeScript, C, C++ and C#. It keeps a green only when it can show why, writes short output for agents, shares passes and machine limits across worktrees, and gives you one live screen over all of them. It works just as well for one person.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/ruff-dark.svg">
    <img src="assets/ruff-light.svg" width="880" alt="Seconds to test ruff, cargo test against fastgate: Nothing changed 46 s against 0.31 s; One small edit 46 s against 1.7 s; New worktree 298 s against 8 s; First run, nothing built 292 s against 274 s. Bad tests caught: 1 of 5 against 5 of 5.">
  </picture>
</p>

## An agent believes every green

A person may doubt a pass that looks odd and run it again. An agent takes the green and builds its next change on it, even when the code is broken. So fastgate reuses a pass only when it can show that nothing the tests read has changed:

- **Everything counts:** your files, the tools and their versions, the settings and the environment.
- **It looks twice.** The inputs are checked again after the run. If a file changed meanwhile, no pass is kept.
- **It checks itself.** About one run in a hundred runs a skipped test anyway and compares.
- **Unsure means run.** A target whose command uses SSH always runs. So does one whose command starts Docker, until you name the images it uses. fastgate does not see what a test reaches from its own code, such as a web service, so mark such a target with `cache-inputs = "never"`. It then runs every time, but for one case: a gate with nothing else to run answers for it from its last green run in a gate, for at most 24 hours, and says so.
- **"Could not run" is never green.** It has its own exit code, 3.

`fastgate why <target>` says why something ran or was skipped, and `--no-cache` runs everything.

### When a test misbehaves

A lucky green is worse when an agent acts on it and a tool remembers it. So fastgate starts every Rust test in a process of its own, while `cargo test` runs all tests of a program in one. This is what each of them does with the same badly behaved test:

| The test | `cargo test` | fastgate |
|---|---|---|
| passes only because another test ran first | green | **red**, and names the test |
| crashes the whole process | red, and the program's other tests give no result | **red for only that test**, with the reason, such as `SIGSEGV`. The others still run |
| never ends | waits until you stop it | **red**, and stopped at its time limit, 90 seconds by default |
| leaves a program running behind it | green, and the program keeps running | **red**, and the program is stopped |
| is misspelled on the command line | green, with 0 tests run | **an error**: no test matches |

The price is small: about 2 seconds for ruff's 10,000 tests. Two tests that use the same file, port or database can still disturb each other, as with `cargo test`. Doctests run as Cargo runs them. The other languages keep their own tool's way of running tests.

## Supported languages

<p>
  <img src="https://img.shields.io/badge/Rust-CE412B?style=flat-square&logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/Go-00ADD8?style=flat-square&logo=go&logoColor=white" alt="Go">
  <img src="https://img.shields.io/badge/Python-3776AB?style=flat-square&logo=python&logoColor=white" alt="Python">
  <img src="https://img.shields.io/badge/TypeScript-3178C6?style=flat-square&logo=typescript&logoColor=white" alt="TypeScript">
  <img src="https://img.shields.io/badge/JavaScript-F7DF1E?style=flat-square&logo=javascript&logoColor=black" alt="JavaScript">
  <img src="https://img.shields.io/badge/C-A8B9CC?style=flat-square&logo=c&logoColor=black" alt="C">
  <img src="https://img.shields.io/badge/C%2B%2B-00599C?style=flat-square&logo=cplusplus&logoColor=white" alt="C++">
  <img src="https://img.shields.io/badge/C%23-512BD4?style=flat-square&logo=dotnet&logoColor=white" alt="C#">
</p>

Anything else runs as a plain command, such as a shell script or another test tool.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh
```

It picks the file for your system, shows the download as it comes, checks its SHA-256 and puts one program in `~/.local/bin`. On a terminal it then opens `fastgate setup`: a page for each machine-wide choice, such as the colour theme and the cores tests may use, where every option says what it means for you and shows what it does on this machine, with the recommended one already picked. `--yes` skips it. On Windows, run it in Git Bash. [More ways to install](#other-ways-to-install).

A coding agent can install it too. Ask yours: *"Install fastgate with `curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh`, then set it up in this project."* The installer sees that an agent runs it, asks nothing, keeps the recommended settings, and tells the agent its next steps: the fastgate skill and `fastgate init`.

To update it, run `fastgate update`. On Windows it installs nothing yet and names the file to download instead. fastgate looks for a newer release at most once a day, beside a run you start on a terminal and in `fastgate tui`, and tells you in one line; `general.check-updates = false` in `~/.fastgate/fastgate.toml` turns that off.

To remove it, run `fastgate uninstall`: it lists what goes, with sizes, and asks first. Each project's own `fastgate.toml` and `.fastgate/` stay.

Then, in your project:

```sh
fastgate init     # finds your tests and writes fastgate.toml and .fastgate/
fastgate run      # runs them
fastgate run      # nothing changed, so it answers at once
```

The second run looks like this:

```console
$ fastgate run
fastgate run: green · 3 targets · 3 cases · reused from the last pass, nothing ran, `--no-cache` runs fresh · 85ms
```

### Teach your coding agent

The fastgate skill tells an agent how to set up fastgate, prove a change and read a failure. `fastgate --skill` prints a short guide it can read at any time.

The skill ships in [Sid's plugin marketplace](https://github.com/sidhanthapoddar99/sids-plugin-marketplace), for Claude Code and Codex.

Claude Code, in a session:

```text
/plugin marketplace add sidhanthapoddar99/sids-plugin-marketplace
/plugin install fastgate@sids-plugin-marketplace
```

Codex:

```sh
codex plugin marketplace add sidhanthapoddar99/sids-plugin-marketplace
codex plugin add fastgate@sids-plugin-marketplace
```

Start a new thread after installing, because that is when Codex picks up new skills.

Cursor, Gemini CLI, Antigravity and others:

```sh
npx skills add sidhanthapoddar99/fastgate --skill fastgate
```

That adds it to the current project. `-g` adds it for all your projects, and `npx skills update fastgate` updates it. You can also copy [`plugins/fastgate/skills/fastgate/`](plugins/fastgate/skills/fastgate/) into your agent's skill folder. Then ask your agent: *"Set up fastgate in this project."*

## Numbers

Reusing proven passes across checkouts also makes every loop shorter. Here is fastgate against each language's own test command, on real open source projects.

| Project | Language | Against | Nothing changed | Small edit | Shared code edited | New worktree | Four worktrees at once | First run |
|---|---|---|---|---|---|---|---|---|
| [ruff](https://github.com/astral-sh/ruff) | Rust | `cargo test` | **149×** | **27×** | **22% faster** | **37×** | – | **6% faster** |
| 15+ private crates | Rust | `cargo test` | **165×** | **27×** | **2.5×** | **12×** | **23×** | **34% faster** |
| [prometheus](https://github.com/prometheus/prometheus) | Go | `go test` | **5.5×** | 16% slower | **6% faster** | **44% faster** | **36% faster** | 6% slower |
| [pydantic](https://github.com/pydantic/pydantic) | Python | `pytest` | **529×** | **3.5×** | **3.4×** | **3.8×** | **34% faster** | **3.4×** |
| [elysia](https://github.com/elysiajs/elysia) | TypeScript | `bun test` | **35×** | **2.5×** | **2.5×** | **2.4×** | – | **2.6×** |
| [vite](https://github.com/vitejs/vite) | TypeScript | `vitest run` | **16×** | 15% slower | 18% slower | 13% slower | – | 13% slower |
| [metro](https://github.com/facebook/metro) | JavaScript | `jest` | **127×** | ≈ | ≈ | ≈ | 12% slower | ≈ |
| [mbedtls](https://github.com/Mbed-TLS/mbedtls) | C | `ctest` | **3.6×** | **16×** | **20% faster** | **26% faster** | **16% faster** | 5% slower |
| [abseil](https://github.com/abseil/abseil-cpp) | C++ | `ctest` | **241×** | **3.4×** | **8% faster** | **6.6×** | **9.7×** | **9% faster** |

**×** is how many times faster fastgate is. Under 2×, the table gives the time saved or added: **44% faster** takes 44% less time, and 12% slower takes 12% more. **≈** is within 3%.

**Small edit** changes code that little else uses. **Shared code edited** changes code that most of the project depends on, so almost everything has to be built and tested again.

### Seconds for each project

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/seconds-dark.svg">
    <img src="assets/seconds-light.svg" width="880" alt="Seconds of each project's own test command, then of fastgate. Nothing changed: ruff 46.1 and 0.31, 15+ private crates 54.5 and 0.33, prometheus 3.6 and 0.65, pydantic 74.1 and 0.14, elysia 3.5 and 0.1, vite 3.3 and 0.21, metro 12.7 and 0.1, mbedtls 13.6 and 3.8, abseil 21.7 and 0.09. Small edit: ruff 46.2 and 1.7, 15+ private crates 56.3 and 2.1, prometheus 7.5 and 8.7, pydantic 74.3 and 21.4, elysia 3.5 and 1.4, vite 3.3 and 3.8, metro 12.8 and 12.8, mbedtls 13.6 and 0.85, abseil 24.5 and 7.2. Shared code edited: ruff 96.2 and 74.8, 15+ private crates 64.6 and 26.3, prometheus 103 and 97.3, pydantic 74.1 and 21.5, elysia 3.5 and 1.4, vite 3.3 and 3.9, metro 12.7 and 13.1, mbedtls 26.2 and 21, abseil 223 and 206. New worktree: ruff 298 and 8, 15+ private crates 211 and 17.2, prometheus 97.9 and 54.6, pydantic 90 and 23.5, elysia 3.4 and 1.4, vite 3.9 and 4.4, metro 19.8 and 19.9, mbedtls 27 and 20, abseil 236 and 35.5. Four worktrees at once: 15+ private crates 779 and 34.5, prometheus 274 and 175, pydantic 95.3 and 62.8, metro 58.3 and 65.1, mbedtls 71.9 and 60.4, abseil 950 and 98. First run: ruff 292 and 274, 15+ private crates 211 and 139, prometheus 175 and 186, pydantic 84 and 24.8, elysia 3.6 and 1.4, vite 3.9 and 4.4, metro 19.7 and 19.8, mbedtls 27.2 and 28.5, abseil 232 and 212.">
  </picture>
</p>

### A ruff pull request, and commits one after another

Two more questions about ruff: how long a pull request takes from an empty build folder, as CI checks one, and how long each commit takes when commits come one after another on a warm machine. Both charts also show `cargo test` without debug info and `cargo nextest`, because fastgate builds without debug info and nextest also runs each test in a process of its own.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/pull-requests-dark.svg">
    <img src="assets/pull-requests-light.svg" width="880" alt="Seconds to check a ruff pull request from an empty build folder, as CI does, the average of five: cargo test 292.6; cargo test, no debug info 268.2; cargo nextest 318.6; fastgate 213.9.">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/commits-dark.svg">
    <img src="assets/commits-light.svg" width="880" alt="Seconds per ruff commit, twenty commits one after another on a warm machine. Average: cargo test 120.8, cargo test, no debug info 103.4, cargo nextest 145.0, fastgate 89.9. Each commit, cargo test and fastgate: 1 dependency 54 and 42; 2 dependency 50 and 43; 3 ty 197 and 156; 4 ty 135 and 92; 5 ty 155 and 119; 6 ty 103 and 69; 7 linter 67 and 53; 8 ty 50 and 43; 9 ty 156 and 111; 10 ty 201 and 160; 11 linter 189 and 122; 12 ty 112 and 81; 13 ty 161 and 104; 14 ty 51 and 57; 15 docs 50 and 43; 16 ty 133 and 99; 17 ty 160 and 117; 18 ty 156 and 113; 19 linter 72 and 57; 20 ty 164 and 114.">
  </picture>
</p>

In a pull request, fastgate runs what the change can reach, with `--changed` against the commit before it, while the other commands run everything. Each starts with no build and no earlier pass. fastgate was faster than `cargo test` on 19 of the 20 commits. On commit 14 it took 57 s against 51 s. `cargo test` ended red on 2 of the 5 pull requests and 9 of the 20 commits, from one or two `ty_server` tests that pass when they run in a process of their own, as they do under nextest and fastgate.

### How it was measured

Five EC2 m7a.2xlarge servers (8 cores, 32 GB) side by side on 25 December 2026, all with fastgate 0.8.1. Two of its settings are not the defaults: it may use all 8 cores, as the other commands do, where it normally keeps a quarter of them free, and its look for known vulnerabilities is off. Each fastgate number is the average of two runs, or the middle one of three or more where the runs differ with no order in them. Two numbers are the average of more runs, as the list below says. In the ruff charts each pull request and each commit ran once. So read a difference of a few percent as no difference. The other commands were measured earlier on the same kind of server and the same project versions, and their numbers are kept, because they do not change when fastgate does. fastgate builds Rust tests without debug info by default, and that is a large part of its gain on Rust, so the ruff charts above also compare `cargo test` without debug info.

- **The first run of its kind can cost more than the next ones.** Where it does so every time, the number is the average of the first two. The first unchanged run after a build takes 7.4 s in mbedtls, because a test passed only at its second try during the build's run, and each one after that takes 0.11 s. The first new worktree takes 25.6 s in the private crates and 9.3 s in ruff, and each one after that 8.8 s and 6.7 s. pydantic's first run took 26.7 s and then 22.9 s, and `pytest` alone 88.7 s and then 79.2 s.
- **prometheus, first run:** the 6% are less than the scatter. The three runs took 166 to 193 s, and earlier runs of `go test` 173 to 197 s. One package writes to the disk and waits for it, which took 57 to 87 s of each fastgate run. The same package makes the runs after a shared edit differ, 91 to 108 s, so that number is the average of eight.
- **abseil** has a new config, which is what `fastgate init` writes and a few lines of a developer. Its numbers cannot be compared with those of earlier versions of this page.
- **abseil, small edit:** the average of 13 runs, 4.4 to 17 s. Building and everything around it takes 4.2 s in each of them. The rest are tests that fastgate runs again by chance: it repeats 1% of the passes it could reuse, to find a wrong one, and a few of abseil's tests take 3 to 13 s.
- **vite:** its config names the files that its tests write themselves, as fastgate advises. Without those lines fastgate tests it again every time. With nothing changed, one of 12 runs repeated its pass by the same chance and took 3.7 s. The number in the table is the middle one, 0.21 s.
- **elysia, four worktrees at once** is left out, because its own command failed tests in every run when four ran at the same time. ruff and vite have no number of their own command there.

The scripts are in [`scripts/bench/`](scripts/bench/).

### Where it does not help

- **The first run** builds and tests everything, so it often takes about as long as your own command. In C and C++ it also fills the compile cache that fastgate's worktrees share, which makes abseil's next worktree 6.6× faster.
- **After an edit, only Rust, Go, C and C++ run just what the edit can reach.** The other languages run the whole target again. pytest and Bun still finish sooner, because fastgate spreads their files over the cores. vite and metro do not: after an edit metro takes as long as its own command, and vite 15 to 18% longer. In Go, a small edit in prometheus takes 8.7 s against 7.5 s. If your tool can pick the related tests itself, as `vitest --changed` does, that is faster there today.
- **C# is not in the table.** Up to 0.7.0 a run with .NET's new test platform could end with exit 3 and `FG6021` on Linux, because the path of the temporary folder was too long for a socket. 0.7.1 repairs that, and Polly, a C# project, is measured with a later release.
- **`__FILE__` in a C or C++ header names a relative path** in a CMake build, such as `../fastgate-checkout/include/log.h`, because that is how worktrees share their compiled files. A test that opens a file through a header's `__FILE__` may not find it, and then fails. Set `share-compiles = false` on such a target. A source file that names `__FILE__` itself keeps its whole path.
- **Four worktrees at once** share the machine's cores and memory, so some of them wait for others. metro's own command finishes sooner when four of it simply run side by side.

## Output written for agents, not eyes

When no person sits at the terminal, tens of thousands of characters of passing lines only crowd the agent's context. When fastgate's output goes through a pipe, which is how coding agents read a command, it turns short by itself. You can ask for the same format by name with `--agent`, or get one document with `--json` on any command. The full log is always written to a file, so nothing is lost.

Here is the real output for one broken test in [ruff](https://github.com/astral-sh/ruff):

```text
fastgate run: 1 target · about 853 cases · about 1.2s
fastgate run: red · 1 of 1 target failed · 853 cases, 1 failed · 2.7s · width 1.5 of 24 · idle 6%
✗ source ruff_source_file line_index::tests::ascii_index crates/ruff_source_file/src/line_index.rs:754:9 assertion `left != right` failed
  left: [0]
  right: [0]
  rerun: fastgate run --no-fail-fast source --case 'ruff_source_file line_index::tests::ascii_index'
next: fix crates/ruff_source_file/src/line_index.rs:754:9
log: ~/.fastgate/logs/ruff-92baf5516513-8c61474c9a1a/logs/1797274407740-1319992/run.log
```

Every failure tells the agent what to do next: where it broke (file and line), the values, the exact command that runs only that test again, the next step and the log's path. For fastgate's own errors, it prints an error code that `fastgate explain <code>` explains. The Rust runner retries recent failures first. Within each group it starts the longest measured cases first.

With many failures, fastgate shows the first six and counts the rest. Across two packages of ruff (853 tests, the same broken test in each tool, 2026-12-15):

| What the agent has to read | `cargo test` | fastgate |
|---|---|---|
| everything passes | 68,267 characters | 252 |
| one test fails | 69,149 characters | 597 |
| nine tests fail | 71,587 characters | 2,199 |

In that run `cargo test -q` still printed 50,921 characters for one failure, because ruff's own test harness ignores `-q`.

The exit code says what happened, so an agent never takes "nothing ran" for green: `0` means all ran and passed, `1` means something failed, `2` means wrong usage or config, and `3` means it could not run or could not be judged.

## Many agents, one machine

An agent does not work alone in one checkout anymore. Several share one machine, each editing its own branch and running tests after every change:

- **Reruns that cost almost nothing, even in a new worktree.** Passes travel across checkouts, branches and reverted changes, so every new worktree starts from what already passed. In ruff, that means 0.31 s instead of 46.1 s when nothing changed, 1.7 s instead of 46.2 s after a small edit, and 8 s instead of 298 s in a new worktree.
- **One queue for every agent.** Ten agents can start tests at the same time. One queue shares the machine's cores and memory between all runs, so none of them crashes the others. `fastgate queue why` says what a waiting run waits for.
- **Suites by name and dated skips.** Slow suites that agents should run only when asked, such as an end-to-end suite, are marked opt-in. `.fastgate/skip.toml` leaves one test out until a date, with a reason, and every run says so (Rust, pytest, CMake and per-file commands).
- **Tests, lint, type checks and clean databases.** fastgate runs each language with your project's own tool. `fastgate gate` runs lint (rustfmt, Clippy, Ruff, Oxlint), type checks (tsc, mypy and more) and tests for your uncommitted changes in one go. One shared PostgreSQL server gives every test case a clean copy.
- **Containers and servers for a test.** Describe a container, a Compose stack or a local server once, as [plain commands in a file](plugins/fastgate/skills/fastgate/references/18_resources.md). fastgate starts a private copy for each test that must run and removes it afterwards. An unchanged test starts nothing.
- **Old projects leave no trace.** `fastgate projects` lists what fastgate keeps of each project on your machine, its run graph included. `fastgate projects remove` shows what a removal would take, and takes it with `--apply`. It never touches the project's own folder. A project in a temporary folder goes by itself a week after its last run.
- **Old Rust builds clean themselves up.** Cargo never removes the old incremental builds in `target/`. Once a day, after a run has given its answer, fastgate removes those that no build has used for at least two days, and it always keeps the newest eight of each crate (Linux). The builds that it keeps in its own folder for a checkout go when that checkout is gone. In the global config, `[retention] old-builds-after-days` sets the days (0 turns both cleanups off) and `old-builds-keep` the copies kept.

## Known vulnerabilities, checked on your machine

Every run and every gate compares the exact versions in your lockfiles with the public lists of known vulnerabilities, for Rust, npm, Bun, pnpm, yarn, Python, Go and .NET. There is nothing to set up, and it adds no visible time to an unchanged run. When it finds something, or could not check something, the answer ends with one line, and `fastgate vulnerabilities` gives each package, the version that fixes it and the advisory. A finding only warns, until the project sets `fail-on` under `[vulnerabilities]` in `fastgate.toml`. What could not be checked is called unknown, never safe.

**What it downloads.** No package name, project name or path leaves your machine. fastgate copies whole lists from [OSV](https://osv.dev) (`osv-vulnerabilities.storage.googleapis.com`), only for the languages your projects use: 3 to 39 MB for each language the first time. After that it fetches what changed, at most once a day, in a process of its own after a run's answer, and never in CI. The global config turns the download off with `refresh-days = 0`, and the whole check with `enabled = false`, both under `[vulnerabilities]`. Not checked: Go's standard library, packages from Git or a private registry, and npm's long history of malicious packages, which `npm-malware = true` adds.

## One screen for the person watching over them

When agents run the tests on their own, you still need to see what the whole machine is doing. `fastgate tui` is for you. It changes nothing by itself: you can edit settings and remove old projects there, and it asks before it does. Its pages (Now, Runs, Errors, Speed, Disk, Activity, Analytics, Improve, Vulnerabilities and the settings) show what every agent runs now, what failed and why, what is slow, how much each agent tests, where the time went, what to change first, and which projects have a package with a known vulnerability.

**Now** shows every run on the machine, how far it is, and why one waits:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/tui-now-dark.svg">
    <img src="assets/tui-now-light.svg" width="880" alt="fastgate's live view, page Now: three runs from three projects work side by side, one of them past its usual time, two more wait in line, and the detail says what holds the first one up. The last finished runs and a ten-minute chart of the processor and memory stand below.">
  </picture>
</p>

**Runs** lists every run with its result and time, and shows where the selected one's time went:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/tui-runs-dark.svg">
    <img src="assets/tui-runs-light.svg" width="880" alt="fastgate's live view, page Runs: the runs of the last week with their result, project, what ran and how long it took. The detail of the selected run ends with its time line: a bar for the whole run and for each target, split into waiting, building and testing, which targets were reused, and a table with each one's threads, memory and disk writes.">
  </picture>
</p>

**Activity** adds up the runs kept, by day and by who started them:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/tui-activity-dark.svg">
    <img src="assets/tui-activity-light.svg" width="880" alt="fastgate's live view, page Activity: a bar for each of the last seven days, split by the agent or person that started its runs, the week's runs, tests and time against the week before, and the numbers of the selected day.">
  </picture>
</p>

The view has nine colour themes, three of them on pure black. Here is Now in `onyx`:

<p align="center">
  <img src="assets/tui-now-onyx.svg" width="880" alt="fastgate's live view, page Now, in the theme onyx: silver text on a pure black ground, with thin grey edges around the side menu and each box. Three runs work, one past its usual time, two wait in line, and the last finished runs stand below.">
</p>

The pictures show sample data.

## Commands and config

The commands you and your agents use most:

| Command | What it does |
|---|---|
| `fastgate init` | Writes `fastgate.toml` from your project, and one file for each group of paths with the tests it runs, in `.fastgate/boundaries/` |
| `fastgate run` | Runs the default test targets that need a fresh pass |
| `fastgate run --all` | Checks all boundaries, including targets normally run by name |
| `fastgate run frontend api` | Checks only the named boundaries or targets |
| `fastgate run --changed main` | Runs only what your branch can affect |
| `fastgate gate` | Lint, type checks and tests for your uncommitted changes |
| `fastgate run --dir <folder>` | Runs in another folder, as if you had gone there first. `--worktree <name>` does the same for a worktree. Both work on every command |
| `fastgate why <target>` | Says why something ran or was skipped |
| `fastgate queue why` | Says what a waiting run waits for |
| `fastgate analyze` | Says where the time of the last seven days went, and what is worth doing about it. `analyze compare --fastgate 0.7.0 0.7.1` sets two versions side by side, and `analyze run <id>` explains one run |
| `fastgate projects` | Lists every project with its runs and disk use. `projects remove` cleans up old and temporary ones; it shows what would go and deletes only with `--apply` |
| `fastgate tui` | Opens the live view |
| `fastgate report draft` | Writes a redacted report about a problem in fastgate itself, for you to read. `fastgate report send <file>` then posts exactly that file as an issue on fastgate's GitHub, after your yes |

`fastgate report send` is the only command that sends a report anywhere, and it sends only through your own logged-in `gh`, so fastgate stores no token. Without `gh` it prints a new-issue link and the file to paste. A draft sends nothing about you or your project: with `gh` logged in, only the run's FG codes go out, to find open issues that may be the same. [The report guide](plugins/fastgate/skills/fastgate/references/11_report.md) says when an agent should report.

Every project needs a `fastgate.toml`. Run `fastgate init` to generate a starting point, then review and commit the paths and inputs. Commands that check a project require this file. Machine commands such as `fastgate setup`, `fastgate queue`, `fastgate status --machine`, `fastgate update` and `fastgate uninstall` work anywhere.

### Project boundaries

A boundary groups paths and supplies settings to its targets. A target belongs to one boundary. Its own settings override the boundary, which overrides the project defaults. Overlapping paths belong to all matching boundaries. Use `uses` for a one-way dependency. Here an edit to packages/ui selects the browser tests. An edit to apps/web leaves the API alone.

Each boundary is one file in `.fastgate/boundaries/`, named after it, with the targets that test it:

```toml
# .fastgate/boundaries/ui.toml
paths = ["packages/ui/**"]
```

```toml
# .fastgate/boundaries/frontend.toml
paths = [
    "apps/web/**",
    "apps/admin/**",
]
uses = ["ui"]
runner = "bun"
budget = "30s"

[target.browser]
cwd = "apps/web"
```

```toml
# .fastgate/boundaries/backend.toml
paths = ["services/api/**"]
include = ["services/api/docs/examples.md"]

[target.api]
runner = "go"
cwd = "services/api"
reads = ["testdata/rates.json"]
```

Use `fastgate run --changed main` to check affected boundaries. An unrelated change outside all boundaries adds nothing. By default, documentation, licences and changelogs do not count. Dependency directories, build output, editor files, caches and logs do not count either when Git does not track them; a tracked file counts unless a project rule excludes it. Set `docs = "include"` under `[boundaries]` in `fastgate.toml`, or in one boundary's file, to count documentation too. Put `.fastignore` at the project root or in a subfolder. Each file follows Git ignore rules in its own folder. Only exclude paths that no test reads. A boundary can add its own `ignore`. Run `fastgate config migrate` to move older settings and commit the result. Use `include` to bring an ignored input back. Lockfiles, installed dependency records, programs, settings, compiler inputs and explicit `reads` still count.

A project set up with 0.3.2 or older keeps these in `fastgate.toml`. Run `fastgate config migrate` once to convert it.

**Only declare a file irrelevant when the build and tests never depend on it.** Fastgate checks the project declaration against Git HEAD. A pass rests on two looks at the files a target counts, one before its run and one after, and a counted file that changed in between stores no pass. On Linux, while a test runs fresh, fastgate also watches the files Git ignores that the target does not already count. One that a test opened and that did not change counts by its content from then on, and FG2048 names it. One that a test read and that changed during the run stores no pass, and FG6038 names it. Declare such a file in `include` or `reads`, so that it counts on every system. Files Git tracks are not watched: a test that reads a tracked file outside its boundary, or a tracked doc, names it in `paths`, `include` or `reads`. What could not be watched gives one FG2051 warning, and the pass is still stored. On macOS and Windows the committed declaration stands alone, and FG2052 says so once per project. Rust doctest scans retain known file inputs and warn once with FG4022 if other inputs are uncertain. See [reuse and its limits](plugins/fastgate/skills/fastgate/references/04_reuse.md).

Fastgate warns about starting outside every boundary or selecting only other boundaries. Set `project-dir-check = false` under `[warnings]` to silence those two warnings. Separate switches cover code with no owner, tracked ignored paths, forced includes and unexpected reads. See [the configuration guide](plugins/fastgate/skills/fastgate/references/02_config.md).

## Other ways to install

```sh
# a certain version, or another folder
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh -s -- --version 0.2.1 --to ~/bin

# from source
git clone https://github.com/sidhanthapoddar99/fastgate.git
cd fastgate/fastgate && cargo build --release --locked
```

You can also take a file from the [releases](https://github.com/sidhanthapoddar99/fastgate/releases) and check it against `SHA256SUMS`.

A release ships Linux, macOS and Windows as three groups, each on x86_64 and arm64. A group whose build or try failed is left out of that release, and its notes say which job failed. `install.sh` then says so in one line and installs the newest release that has a file for your system, still checked against its `SHA256SUMS`. With `--version`, a version that has no file for your system fails instead.

| System | x86_64 | arm64 | State |
|---|---|---|---|
| Linux with systemd 254 or newer, such as Ubuntu 24.04 or newer | ✓ | ✓ | Used every day. Needs a systemd user session, as a normal login has |
| macOS 13 or newer | ✓ | ✓ | New. Each release is tried on a real Mac |
| Windows 10 or newer | ✓ | ✓ | New. Each release is tried on a real Windows |

fastgate also needs Git, and your project's own tools on `PATH`. It sends nothing anywhere: passes and logs stay in `~/.fastgate`.

## Documentation

- `fastgate help` explains every command, and `fastgate explain <code>` every error.
- [The guide](plugins/fastgate/skills/fastgate/SKILL.md) covers setup, caching, the queue and CI. `fastgate --skill` prints a short guide for your agent.
- [Setting fastgate up in a real project](plugins/fastgate/skills/fastgate/references/05_setup.md): many crates, several languages, services and CI.
- [Example configs](plugins/fastgate/skills/fastgate/templates/) for common shapes of project: a Rust workspace, Python, JS workspaces, Go, CMake, .NET, a full-stack app and a monorepo.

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
