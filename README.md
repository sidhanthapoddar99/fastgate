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
    <img src="assets/ruff-light.svg" width="880" alt="Seconds to test ruff, cargo test against fastgate: Nothing changed 46 s against 0.31 s; One small edit 46 s against 1.7 s; New worktree 298 s against 8 s; First run, nothing built 292 s against 275 s. Bad tests caught: 1 of 5 against 5 of 5.">
  </picture>
</p>

## An agent believes every green

A person may doubt a pass that looks odd and run it again. An agent takes the green and builds its next change on it, even when the code is broken. So fastgate reuses a pass only when it can show that nothing the tests read has changed:

- **Everything counts:** your files, the tools and their versions, the settings and the environment.
- **It looks twice.** The inputs are checked again after the run. If a file changed meanwhile, no pass is kept.
- **It checks itself.** About one run in a hundred runs a skipped test anyway and compares.
- **Unsure means run.** A check whose command uses SSH always runs. So does one whose command starts Docker, until you name the images it uses. fastgate does not see what a test reaches from its own code, such as a web service, so write `reuse: false` for such tests. They then run every time, but for one case: a full run with nothing else to do answers for them from their last green run, for at most 24 hours, and says so.
- **"Could not run" is never green.** It has its own exit code, 3.

`fastgate why <check>` says why something ran or was skipped, and `--no-cache` runs everything.

### When a test misbehaves

A lucky green is worse when an agent acts on it and a tool remembers it. So fastgate starts every Rust test in a process of its own, while `cargo test` runs all tests of a program in one. This is what each of them does with the same badly behaved test:

| The test | `cargo test` | fastgate |
|---|---|---|
| passes only because another test ran first | green | **red**, and names the test |
| crashes the whole process | red, and the program's other tests give no result | **red for only that test**, with the reason, such as `SIGSEGV`. The others still run |
| passes after its case limit | green | **green with FG6011**, which names the test, its time and the limit. The pass can be reused |
| never ends | waits until you stop it | stopped at 90 seconds by default (three times the 30-second case limit). **Red** unless the machine was overloaded, when the case is unjudged (exit 3) |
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

Anything else runs as a command of your own, such as a shell script or another test tool.

## Install

Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh
```

Windows (PowerShell 5.1 or 7):

```powershell
irm https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.ps1 | iex
```

It picks the file for your system, shows the download as it comes, checks its SHA-256 and puts one program in `~/.local/bin` (`%USERPROFILE%\.local\bin` on Windows). On a terminal it then opens `fastgate setup`: a page for each machine-wide choice, such as the colour theme and the cores tests may use, where every option says what it means for you and shows what it does on this machine, with the recommended one already picked. `--yes` (`-Yes` in PowerShell) skips it. On Windows, `install.sh` also works in Git Bash. [More ways to install](#other-ways-to-install).

A coding agent can install it too. Ask yours: *"Install fastgate with `curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh`, then set it up in this project."* The installer sees that an agent runs it, asks nothing, keeps the recommended settings, and tells the agent its next steps: the fastgate skill and `fastgate init`.

To update it, run `fastgate update`. fastgate looks for a newer release at most once a day, beside a run you start on a terminal and in `fastgate tui`, and tells you in one line; `check-updates: false` in `~/.fastgate/fastgate.yaml` turns that off. A run that uses an older fastgate than the newest one on your computer names both versions in one line, because an agent's shell can be older than your last update.

To remove it, run `fastgate uninstall`: it lists what goes, with sizes, and asks first. Each project's own `.fastgate/` stays.

Then, in your project:

```sh
fastgate init     # finds your code and writes .fastgate/, a few lines of YAML
fastgate run      # runs them
fastgate run      # nothing changed, so it answers at once
```

The second run looks like this:

```console
$ fastgate run
fastgate run: green · 3 checks · 3 cases · reused from the last pass, nothing ran, `--no-cache` runs fresh · 85ms · in shop (main)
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
| 15+ private crates | Rust | `cargo test` | **202×** | **28×** | **2.5×** | **12×** | **23×** | **35% faster** |
| [prometheus](https://github.com/prometheus/prometheus) | Go | `go test` | **5.6×** | 17% slower | **5% faster** | **43% faster** | **38% faster** | ≈ |
| [pydantic](https://github.com/pydantic/pydantic) | Python | `pytest` | **529×** | **3.5×** | **3.6×** | **3.8×** | **29% faster** | **3.4×** |
| [elysia](https://github.com/elysiajs/elysia) | TypeScript | `bun test` | **39×** | **2.5×** | **2.7×** | **2.4×** | – | **2.6×** |
| [vite](https://github.com/vitejs/vite) | TypeScript | `vitest run` | **15×** | 15% slower | 18% slower | 13% slower | – | 13% slower |
| [metro](https://github.com/facebook/metro) | JavaScript | `jest` | **141×** | ≈ | ≈ | ≈ | 12% slower | ≈ |
| [mbedtls](https://github.com/Mbed-TLS/mbedtls) | C | `ctest` | **113×** | **14×** | **19% faster** | **26% faster** | **14% faster** | 5% slower |
| [abseil](https://github.com/abseil/abseil-cpp) | C++ | `ctest` | **217×** | **3.8×** | **6% faster** | **6.6×** | **9.5×** | **8% faster** |

**×** is how many times faster fastgate is. Under 2×, the table gives the time saved or added: **42% faster** takes 42% less time, and 13% slower takes 13% more. **≈** is within 3%.

**Small edit** changes code that little else uses. **Shared code edited** changes code that most of the project depends on, so almost everything has to be built and tested again.

### Seconds for each project

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/seconds-dark.svg">
    <img src="assets/seconds-light.svg" width="880" alt="Seconds of each project's own test command, then of fastgate. Nothing changed: ruff 46.1 and 0.31, 15+ private crates 54.5 and 0.27, prometheus 3.6 and 0.64, pydantic 74.1 and 0.14, elysia 3.5 and 0.09, vite 3.3 and 0.22, metro 12.7 and 0.09, mbedtls 13.6 and 0.12, abseil 21.7 and 0.1. Small edit: ruff 46.2 and 1.7, 15+ private crates 56.3 and 2, prometheus 7.5 and 8.8, pydantic 74.3 and 21, elysia 3.5 and 1.4, vite 3.3 and 3.8, metro 12.8 and 12.8, mbedtls 13.6 and 0.98, abseil 24.5 and 6.5. Shared code edited: ruff 96.2 and 75.1, 15+ private crates 64.6 and 26.1, prometheus 103 and 98.1, pydantic 74.1 and 20.8, elysia 3.5 and 1.3, vite 3.3 and 3.9, metro 12.7 and 13, mbedtls 26.2 and 21.2, abseil 223 and 209. New worktree: ruff 298 and 8, 15+ private crates 211 and 17.1, prometheus 97.9 and 56, pydantic 90 and 23.5, elysia 3.4 and 1.4, vite 3.9 and 4.4, metro 19.8 and 20.1, mbedtls 27 and 19.9, abseil 236 and 35.8. Four worktrees at once: 15+ private crates 779 and 33.5, prometheus 274 and 171, pydantic 95.3 and 67.2, metro 58.3 and 65.5, mbedtls 71.9 and 61.5, abseil 950 and 100. First run: ruff 292 and 275, 15+ private crates 211 and 138, prometheus 175 and 174, pydantic 84 and 24.4, elysia 3.6 and 1.4, vite 3.9 and 4.4, metro 19.7 and 19.9, mbedtls 27.2 and 28.5, abseil 232 and 214.">
  </picture>
</p>

### A ruff pull request, and commits one after another

Two more questions about ruff: how long a pull request takes from an empty build folder, as CI checks one, and how long each commit takes when commits come one after another on a warm machine. Both charts also show `cargo test` without debug info and `cargo nextest`, because fastgate builds without debug info and nextest also runs each test in a process of its own.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/pull-requests-dark.svg">
    <img src="assets/pull-requests-light.svg" width="880" alt="Seconds to check a ruff pull request from an empty build folder, as CI does, the average of five: cargo test 292.6; cargo test, no debug info 268.2; cargo nextest 318.6; fastgate 214.5.">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/commits-dark.svg">
    <img src="assets/commits-light.svg" width="880" alt="Seconds per ruff commit, twenty commits one after another on a warm machine. Average: cargo test 120.8, cargo test, no debug info 103.4, cargo nextest 145.0, fastgate 90.2. Each commit, cargo test and fastgate: 1 dependency 54 and 43; 2 dependency 50 and 43; 3 ty 197 and 157; 4 ty 135 and 93; 5 ty 155 and 118; 6 ty 103 and 69; 7 linter 67 and 53; 8 ty 50 and 43; 9 ty 156 and 111; 10 ty 201 and 161; 11 linter 189 and 124; 12 ty 112 and 82; 13 ty 161 and 105; 14 ty 51 and 57; 15 docs 50 and 43; 16 ty 133 and 99; 17 ty 160 and 116; 18 ty 156 and 112; 19 linter 72 and 59; 20 ty 164 and 114.">
  </picture>
</p>

In a pull request, fastgate runs what the change can reach, with `--changed` against the commit before it, while the other commands run everything. Each starts with no build and no earlier pass. Each of the five takes 212 to 220 s. Four of them change test data, and the config says which packages read it (`data-readers`), so the other packages keep their passes. fastgate was faster than `cargo test` on 19 of the 20 commits. On commit 14 it took 57 s against 51 s. `cargo test` ended red on 2 of the 5 pull requests and 9 of the 20 commits, from one or two `ty_server` tests that pass when they run in a process of their own, as they do under nextest and fastgate.

### RAM cache

On Linux, fastgate can keep build files in RAM between edits. All checkouts share one RAM cache limit. The queue counts files already in the cache and space reserved for new writes.

#### Disk writes of Rust builds

With an 8 GiB cache, forty Rust edits in four worktrees wrote 59 to 98% less to the SSD and took no longer.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/disk-writes-dark.svg">
    <img src="assets/disk-writes-light.svg" width="880" alt="Gigabytes written to the SSD during forty Rust edits in four worktrees, with fastgate's RAM cache off and at 8 GiB: fastgate itself 92.8 GB and 22.4 GB; ruff 61.0 GB and 25.2 GB; 3 private crates 13.9 GB and 0.25 GB.">
  </picture>
</p>

| Project | Written, cache off | Written, 8 GiB cache | Time, cache off | Time, 8 GiB cache |
|---|---|---|---|---|
| fastgate itself | 92.8 GB | **22.4 GB** | 418 s | 413 s |
| [ruff](https://github.com/astral-sh/ruff) | 61.0 GB | **25.2 GB** | 869 s | 848 s |
| 3 private crates | 13.9 GB | **0.25 GB** | 106 s | 106 s |

#### Set the RAM cache limit

The cache is off by default. To enable it, add these settings to `~/.fastgate/fastgate.yaml`.

```yaml
ram:
  budget: 8GiB
  empty-after: 4h
```

The first Rust test build runs on disk to measure its memory use. `fastgate run` and `fastgate merge` share that measurement across compiler job counts.

When a checkout uses its own build folder, a Rust library can be a link to the file in RAM. To include test programs, set `ram-test-programs: true` in `.fastgate/languages/rust.yaml`. Leave it off if tests find files relative to their executable or run where the RAM directory is invisible. Cargo keeps its usual paths. The cache saves the last build to disk when it frees the space, so several edits can share one disk write. After a restart Cargo rebuilds any missing files.

A recipe block can share this limit. If its tool takes a scratch directory from an environment variable, name that variable in the block. For example, a script that reads `BUILD_ROOT` could use the following recipe.

```yaml
env:
  BUILD_ROOT: "{project}/target/generator"
ram-folder:
  variable: BUILD_ROOT
run: [sh, scripts/generate.sh]
reads: [data/**, scripts/generate.sh]
writes: [generated/tables/**]
```

The first build measures the folder on disk. Later runs can reuse a private RAM folder, which may disappear at any time between runs. Keep published files outside it. The script must be able to start with an empty folder. The RAM cache supplies no compiler wrapper and copies no recipe files back to disk. A run stopped for memory can retry once on disk.

By default a checkout gives its RAM back four hours after it last used the RAM cache. Set `empty-after: never` to keep it warm longer. A run waiting for memory can still reclaim idle entries. On Linux the systemd user manager wakes fastgate to clear them. Without it the next fastgate command does the work.

`fastgate doctor` shows the idle time and countdown for each checkout. To free the space now, choose **Clear RAM cache** (shortened to **Clear RAM** or **Clear**) under **Machine** in the live view and confirm, or run `fastgate cache clear-ram`. Both leave busy entries alone. As at shutdown, fastgate saves changed compiler files when the latest builds of a package's unsaved units took at least a minute of compiler time in total. Repeated edits to one unit count only its most recent build.

- **How much you save depends on what fits.** The three private crates fit into the cache completely. With only 3 GiB, the cache was full and they wrote 4.0 GB, 71% less. When one checkout of fastgate alone needed about twice what the cache holds, 15 small edits wrote 7.0 GB instead of 14.7 GB.
- **The first edit after you return to an older worktree can take longer** when its files had to leave the cache. In our test it took 20 s instead of 9 s, and the edit after it was as fast as usual.
- **Measured** on 29 December 2026 on EC2 i4i.8xlarge servers, with 16 cores and 64 GB for each run and a local NVMe disk. Thirty edits changed one crate and ten changed code that most others use. The gigabytes are everything the disk received. Each number is one run, so read a time difference of a few percent as no difference. ruff and fastgate were measured with the last builds before 0.10.3, the private crates with 0.10.3 itself.

### How it was measured

This is about the seconds above; the disk writes name their own machine. Five EC2 m7a.2xlarge servers (8 cores, 32 GB) side by side on 26 December 2026, all with fastgate 0.9.3. Only the chart of the commits is from 0.9.1; its first eight commits, run again with 0.9.3, took the same within 2%. Two of its settings are not the defaults: it may use all 8 cores, as the other commands do, where it normally keeps a quarter of them free, and its look for known vulnerabilities is off. Each fastgate number is the average of two runs, or the middle one of three or more where the runs differ with no order in them. The shared edit of prometheus is the average of three, and the small edit of abseil the average of 13. In the ruff charts each pull request and each commit ran once. So read a difference of a few percent as no difference. The other commands were measured earlier on the same kind of server and the same project versions, and their numbers are kept, because they do not change when fastgate does. fastgate builds Rust tests without debug info by default, and that is a large part of its gain on Rust, so the ruff charts above also compare `cargo test` without debug info.

- **The first run of its kind can cost more than the next ones.** Where it does so every time, the number is the average of the first two. The first new worktree takes 25.6 s in the private crates and 9.4 s in ruff, and each one after that 8.7 s and 6.7 s. pydantic's first run took 26.4 s and then 22.5 s, and `pytest` alone 88.7 s and then 79.2 s.
- **prometheus** differs from run to run, because one of its packages writes to the disk and waits for it. The first run took 171 to 182 s, and earlier runs of `go test` 173 to 197 s. The run after a shared edit took 93 to 107 s.
- **prometheus, four worktrees at once:** the two runs took 168 and 174 s, and those of 0.9.1 took 178 to 230 s. The time depends on how many cores each worktree got at its start, because `go test` cannot take more later.
- **abseil** has a new config, which is what `fastgate init` writes and a few lines of a developer. Its numbers cannot be compared with those of earlier versions of this page.
- **C and C++, small edit:** on Linux each test program keeps a pass of its own, so an edit runs only the programs it reaches. abseil took 4.4 to 9.5 s, because fastgate runs one kept pass again at random to check it, and some of them are long.
- **vite:** its config names the files that its tests write themselves, as fastgate advises. Without those lines fastgate tests it again every time.
- **elysia, four worktrees at once** is left out, because its own command failed tests in every run when four ran at the same time. ruff and vite have no number of their own command there. vite's tests share one fixed port, so some of them fail when several copies start at the same moment: three of four such runs were red.

The scripts are in [`scripts/bench/`](scripts/bench/).

### Where it does not help

- **The first run** builds and tests everything, so it often takes about as long as your own command. In C and C++ it also fills the compile cache that fastgate's worktrees share, which makes abseil's next worktree 6.6× faster.
- **After an edit, only Rust, Go and, on Linux, C and C++ run just what the edit can reach.** The other languages run the whole group of tests again, and so do C and C++ on macOS and Windows, after building only what changed. pytest and Bun still finish sooner, because fastgate spreads their files over the cores. vite and metro do not: after an edit metro takes as long as its own command, and vite 15 to 18% longer. In Go, a small edit in prometheus takes 8.8 s against 7.5 s. If your tool can pick the related tests itself, as `vitest --changed` does, that is faster there today.
- **C# is not in the table.** Up to 0.7.0 a run with .NET's new test platform could end with exit 3 and `FG6021` on Linux, because the path of the temporary folder was too long for a socket. 0.7.1 repairs that, and Polly, a C# project, is measured with a later release.
- **`__FILE__` in a C or C++ header names a relative path** in a CMake build, such as `../fastgate-checkout/include/log.h`, because that is how worktrees share their compiled files. A test that opens a file through a header's `__FILE__` may not find it, and then fails. Set `share-compiles: false` in `.fastgate/languages/c.yaml` then. A source file that names `__FILE__` itself keeps its whole path.
- **Four worktrees at once** share the machine's cores and memory, so some of them wait for others. metro's own command finishes sooner when four of it simply run side by side.

## Output written for agents, not eyes

When no person sits at the terminal, tens of thousands of characters of passing lines only crowd the agent's context. When fastgate's output goes through a pipe, which is how coding agents read a command, it turns short by itself. You can ask for the same format by name with `--agent`, or get one document with `--json` on any command. The full log is always written to a file, so nothing is lost.

Here is the output for one broken test in [ruff](https://github.com/astral-sh/ruff):

```text
fastgate run: 1 check · about 853 cases · about 1.2s
fastgate run: red · 1 of 1 check failed · 853 cases, 1 failed · 2.7s · threads 24 of 24, 6% used · idle 6% of the time · in ruff (main)
✗ source.unit ruff_source_file line_index::tests::ascii_index crates/ruff_source_file/src/line_index.rs:754:9 assertion: left [0], right [0]
  left: [0]
  right: [0]
  rerun: fastgate run --no-fail-fast source.unit --case 'ruff_source_file line_index::tests::ascii_index'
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

- **Reruns that cost almost nothing, even in a new worktree.** Passes travel across checkouts, branches and reverted changes, so every new worktree starts from what already passed. In ruff, that means 0.31 s instead of 46.1 s when nothing changed, 1.7 s instead of 46.2 s after a small edit, and 8.2 s instead of 298 s in a new worktree.
- **One queue for every agent.** Ten agents can start tests at the same time. One queue shares the machine's cores and memory between all runs, so none of them crashes the others. `fastgate queue why` says what a waiting run waits for.
- **Suites by name and dated skips.** Slow suites that agents should run only when asked, such as an end-to-end suite, carry `when: asked`. `.fastgate/skip.yaml` leaves one test out until a date, with a reason, and every run says so (Rust, pytest, CTest and commands that run once for each file).
- **Tests, lint, type checks and clean databases.** fastgate runs each language with your project's own tool. `fastgate run` checks lint (rustfmt, Clippy, Ruff, Oxlint), types (tsc, mypy and more), tests and your own commands in one go. One shared PostgreSQL server gives every test a clean copy.
- **Databases, containers and servers for a test.** Describe a database, a Compose stack or a local server once, as [plain commands in a file](plugins/fastgate/skills/fastgate/references/18_resources.md). fastgate starts it when a test must run, shares it between runs and worktrees that want the same, gives each test fresh data where you ask for it, and ends it when nobody uses it. An unchanged test starts nothing.
- **Old projects leave no trace.** `fastgate projects` lists what fastgate keeps of each project on your machine, its run graph included. `fastgate projects remove` shows what a removal would take, and takes it with `--apply`. It never touches the project's own folder. A project in a temporary folder goes by itself a week after its last run.
- **Rust builds have a size limit on Linux and macOS.** After a Rust run, fastgate checks for growth at most every 15 minutes. Above 40 GiB per checkout build folder it trims older copies of your crates, even those built by plain Cargo. It keeps dependencies and the newest copy of each target, kind and profile. A warning says when these still exceed the limit. Set `retention.checkout-builds: 60GiB` in `~/.fastgate/fastgate.yaml` to raise it, or use `0` or `never` to disable it. [How cleanup works](fastgate/README.md#rust-build-folders)
- **Old incremental copies expire separately.** Once a day, fastgate removes copies unused for at least two days and keeps the newest eight per crate. Set `retention.old-builds-after-days` and `retention.old-builds-keep` in the same file. Zero days disables age-based cleanup.

## Known vulnerabilities, checked on your machine

Every run compares the exact versions in your lockfiles with the public lists of known vulnerabilities, for Rust, npm, Bun, pnpm, yarn, Python, Go and .NET, and the steps that your GitHub workflows take from others. There is nothing to set up, and it adds no visible time to an unchanged run. When a run finds something or cannot check it, you get a one-line summary, and `fastgate vulnerabilities` shows what to do first, with an update command when available, then lists each package and its advisories. A finding only warns, until the project writes `vulnerabilities: { fail-on: high }` in `.fastgate/fastgate.yaml`. What could not be checked is called unknown, never safe, and `fastgate vulnerabilities` counts what it did not look at, such as container images and copied libraries.

**What it downloads.** No package name, project name or path leaves your machine. fastgate copies whole lists from [OSV](https://osv.dev) (`osv-vulnerabilities.storage.googleapis.com`), only for the languages your projects use: 3 to 39 MB for each language the first time, and 0.1 MB for the steps of GitHub's workflows. After that it fetches what changed, at most once a day, in a process of its own after a run's answer, and never in CI. Under `vulnerabilities` in `~/.fastgate/fastgate.yaml`, `refresh-days: 0` turns the download off, and `enabled: false` the whole check. Not checked: Go's standard library, packages from Git or a private registry, and npm's long history of malicious packages, which `npm-malware: true` adds.

Before you push, `fastgate secrets` uses Betterleaks 2 to check your change and commit messages for leaked keys on your machine, and [a run can require it](plugins/fastgate/skills/fastgate/references/02_config.md#leaked-keys). By default, the check finds keys with a shape of their own, not passwords. `fastgate secrets --all` lists the less certain ones, among them some passwords.

## One screen for the person watching over them

When agents run the tests on their own, you still need to see what the whole machine is doing. `fastgate tui` is for you. It changes nothing by itself: you can edit settings and remove old projects there, and it asks before it does. Its pages (Now, Recent, Runs, Errors, Speed, Disk, Activity, Analytics, Improve, Vulnerable and the settings) show what every agent runs now, what ended last, what failed and why, what is slow, how much each agent tests, where the time went, what to change first, and which projects have a package with a known vulnerability.

**Now** shows every run on the machine, how far it is, and why one waits:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/tui-now-dark.svg">
    <img src="assets/tui-now-light.svg" width="880" alt="fastgate's live view, page Now: three runs from three projects work side by side, one of them past its usual time, two more wait in line, and the detail says what holds the first one up. The last finished runs and a ten-minute chart of the processor and memory stand below.">
  </picture>
</p>

**Every page about projects starts with all of them.** Errors, for one, says which project fails now. Enter opens a project, and Esc goes back:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/tui-projects-dark.svg">
    <img src="assets/tui-projects-light.svg" width="880" alt="fastgate's live view, page Errors: five projects, each with how many causes fail now, what fails sometimes, what is new today, its failed runs of the last seven days and its last failure. The detail of the selected project has its folder, its runs now, its worktrees and its newest runs.">
  </picture>
</p>

**Runs**, opened on one project, lists each of its runs with the result and the time, and shows where the selected one's time went:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/tui-runs-dark.svg">
    <img src="assets/tui-runs-light.svg" width="880" alt="fastgate's live view, page Runs, opened on one project: its runs of the last week with their result, what ran and how long it took. The detail of the selected run ends with its time line: a bar for the whole run and for each check, split into waiting, building and testing, which checks were reused, and a table with each one's threads, memory and disk writes.">
  </picture>
</p>

**Activity** adds up the runs of one project, or of all, by day and by who started them:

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
| `fastgate init` | Looks through your project and writes `.fastgate/`: one small file for each part of the code |
| `fastgate run` | Checks the whole project: lint and format, types, tests, and then your own commands. What did not change answers from its last pass |
| `fastgate run --delta main` | Checks only what your branch can affect. `--delta HEAD` takes only your uncommitted changes |
| `fastgate run --only lint,types` | Takes only some kinds of check: `lint`, `types`, `tests` or `checks` |
| `fastgate run web api.unit` | Takes only the checks of the part `web`, and the group `unit` of `api` |
| `fastgate run --all` | Takes everything, also what normally runs only by name |
| `fastgate run --no-fail-fast` | Goes on after a failure and shows every one |
| `fastgate inspect` | Checks the project's file and folder rules and reports how many places each rule checked |
| `fastgate inspect --rules <path>` | Shows which rules apply to a path before you write the file |
| `fastgate run --dir <folder>` | Runs in another folder, as if you had gone there first. `--worktree <name>` does the same for a worktree. Both work on every command |
| `fastgate why <check>` | Says why something ran or was skipped |
| `fastgate queue why` | Says what a waiting run waits for |
| `fastgate analyze` | Says where the time of the last seven days went, and what is worth doing about it. `analyze compare --fastgate 0.7.0 0.7.1` sets two versions side by side, and `analyze run <id>` explains one run |
| `fastgate analyze code` | Ranks large files that change often, shows the usual wait after an edit, tracks growth of code and tests over 30 days and lists files in different packages that tend to change together |
| `fastgate projects` | Lists every project with its runs and disk use. `projects remove` cleans up old and temporary ones; it shows what would go and deletes only with `--apply` |
| `fastgate tui` | Opens the live view |
| `fastgate report draft` | Writes a redacted report about a problem in fastgate itself, for you to read. `fastgate report send <file>` then posts exactly that file as an issue on fastgate's GitHub, after your yes |
| `fastgate report decline <kind>` | Remembers your no to a kind of fault, so no run on this computer tells of it again. `--undo` takes it back |

`fastgate report send` is the only command that sends a report anywhere, and it sends only through your own logged-in `gh`, so fastgate stores no token. Without `gh` it prints a new-issue link and the file to paste. A draft sends nothing about you or your project: with `gh` logged in, only the run's FG codes go out, to find open issues that may be the same. [The report guide](plugins/fastgate/skills/fastgate/references/11_report.md) says when an agent should report.

When a run shows by its own numbers that fastgate itself was at fault, such as a minute of waiting for memory while nothing else ran, its last line says so, and whether the fault was reported. Your agent decides when to ask you for a yes or no. After a yes, `fastgate report draft --fault <kind>` writes the title and the text. The line comes each time, never in CI, and never again for a kind after your no. `ask-to-report: false` in `~/.fastgate/fastgate.yaml` turns these lines off.

### The config

A project's config is a folder of small YAML files, `.fastgate/`. `fastgate init` writes the first ones, and for many projects they are all:

```yaml
# .fastgate/boundaries/api.yaml
paths: [services/api/**]
language: rust
```

A **boundary** is one part of your code. These two lines give it lint, format, type check and tests, with the tools that the project already has, and every check is kept by itself. Write more only where the project differs. Here an edit in `packages/ui` also runs the tests of `web`, and a second group of tests gets a database:

```yaml
# .fastgate/boundaries/web.yaml
paths: [apps/web/**]
uses: [ui]                          # the files of another boundary count too
language: typescript
recipes: [types]                    # made first, when its schema changed
```

```yaml
# .fastgate/boundaries/backend.yaml
paths: [backend/**]
language: rust

test:
  unit: {}
  database:
    packages: [store]
    ignored: only                   # the tests marked #[ignore]
    resources:
      - database.postgres: { refresh: each-test }    # a clean copy for each test

custom:
  licences:                         # a command of your own, in the same run
    type: check
    run: [cargo, deny, check, licenses]
    reads: [deny.toml, Cargo.lock]
```

| File | Holds |
|---|---|
| `.fastgate/fastgate.yaml` | the project's own settings, such as time limits. It may be empty |
| `.fastgate/boundaries/<name>.yaml` | one part of the code: its files, its language, its checks |
| `.fastgate/languages/<language>.yaml` | what is the same for every boundary of a language, such as the test tool |
| `.fastgate/recipes/<name>.yaml` | how to make files that a check needs, such as generated types |
| `.fastgate/resources/<name>.yaml` | a service that stays on while tests run, such as a database |
| `.fastgate/rules/<name>.yaml` | [project rules](#project-rules) checked by `fastgate inspect` and by a full `fastgate run` |
| `.fastignore` | paths that no check reads |

`~/.fastgate/fastgate.yaml` holds the settings of your machine, such as how much of it stays free. `fastgate check` finds mistakes in all of them, and `fastgate config explain <key>` says what a key does and which file won. [The config guide](plugins/fastgate/skills/fastgate/references/02_config.md) has the rest, and [the templates](plugins/fastgate/skills/fastgate/templates/) are whole configs for common shapes of project.

**Name what fastgate can't see.** A pass counts every file of its boundary, what the compiler read, the tools and the settings. Caches, build output and documents such as Markdown and `docs/` don't count, unless `reads` names them: a test that opens `docs/guide.md` needs `reads: [docs/**]`. On Linux, fastgate also watches which ignored files a test opens. A file that a test opens somewhere else belongs in `reads`, and `fastgate check --reads <check>` finds it for you. See [reuse and its limits](plugins/fastgate/skills/fastgate/references/04_reuse.md).

### Project rules

Use a compiler or linter setting when it can enforce a requirement. Use
`fastgate inspect` for file and folder conventions you write down. For
example, Clippy enforces your limits. This rule checks that each matching
crate manifest has a limits file beside it.

```yaml
# .fastgate/rules/crates.yaml
limits-in-each-crate:
  why: our crates use stricter limits than Clippy's defaults
  for-each: { file: "apps/**/Cargo.toml" }
  needs: [./clippy.toml]
  except:
    - path: apps/**/vendor/**
      reason: outside code, kept as published
```

For `apps/ember/crates/tally/Cargo.toml`, the rule looks for
`apps/ember/crates/tally/clippy.toml`. The `**` covers nested folders.
The `./` in `needs` starts beside each matching file.

Run `fastgate inspect` to see how many places each rule checked, how many
it skipped by exception and what broke. A narrower pattern such as
`apps/*/Cargo.toml` would miss the nested crate. The report points out
other folders with a `Cargo.toml` so you can spot that gap.

Violations give hints by default. Set `level: fail` to turn a run red on a
violation. **A rule that matches nothing always fails.** With no rules the
run skips inspection. See the [rule examples](plugins/fastgate/skills/fastgate/references/02_config.md#project-rules)
for folder contents and paths derived from data.

## Other ways to install

```sh
# a certain version, or another folder (Linux, macOS, Git Bash)
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh -s -- --version 0.2.1 --to ~/bin

# from source
git clone https://github.com/sidhanthapoddar99/fastgate.git
cd fastgate/fastgate && cargo build --release --locked
```

```powershell
# a certain version, or another folder (Windows PowerShell 5.1 or 7)
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.ps1))) -Version 0.12.3 -To "$HOME\bin"
```

With [mise](https://mise.jdx.dev), pin a release in `mise.toml` using its `github:` backend (the older `ubi:` backend was removed from mise):

```toml
[tools]
"github:sidhanthapoddar99/fastgate" = "0.12.3"
```

When mise installed fastgate, update it with `mise upgrade`; `fastgate update` refuses to replace it behind mise's back.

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

- Rerun only the related tests with Vitest, and the affected CTest programs on macOS and Windows too.
- Several runs side by side when the machine has room.
- A cache shared between machines and CI.
- Unity tests.

## Contributing

Bug reports and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) says how to build and test. Please report a security problem [in private](SECURITY.md).

## License

[MIT](LICENSE)
