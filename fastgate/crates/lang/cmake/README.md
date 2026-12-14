# fastgate-lang-cmake

Holds everything fastgate knows about CMake and CTest, behind the run crate's `Language` hook, so the run crate never names them.

## Public API

| Item | What it gives |
|---|---|
| `Cmake` | the run's `Language` for the tests of a C or C++ project. `Cmake::new` takes the project's folder of CMake builds in fastgate's home, made only when a target asks for it, and the home's folder of fetched programs. The CLI registers it |
| `stand_in_for_a_compiler` | the work of `fastgate __compile`, which CMake starts in place of each compiler of a shared build. The CLI asks it first in `main` |
| `Builds` | the type of that folder's maker |
| `folders` | the build folders on the disk, for `fastgate cache`: `list` gives each with its checkout, size and last use, and `prune` removes the ones nobody uses, or says which. `shared` gives the size of the compiled files that worktrees share |

## A run

1. **Folder** (`folder.rs`). Each checkout and each set of options (the source folder, preset, build type, configure words, compilers and the environment CMake reads) has a build folder of its own, so nothing is built in the source tree and two configurations never share an object. A run holds the folder's lock from its configure call to its last test. A folder goes when its checkout is gone, or after 30 days without a run, and never while a run has it (`folder/upkeep.rs`).
2. **Configure** (`build.rs`). It runs only when something it read changed. Another CMake, compiler or settings file empties the folder. A changed `CMakeLists.txt` or `*.cmake` file drops CMake's cache alone, because the cache keeps the old defaults of `option()` and `set(... CACHE)`. Files that came or went only configure again, for `file(GLOB)`. CMake tells no build tool which files the project's own calls read, such as `file(STRINGS)`, `file(READ)` or `if(EXISTS)`, so each configure writes a trace of its commands and `asked.rs` keeps the files and folders they name, ignored ones too. A change there drops CMake's cache. A program that the project starts with a path in the checkout may read any file there, so then every changed file configures again. The generator is Ninja when it is installed, unless the words, the environment or a preset name one.
3. **Changes that file times do not show** (`changes.rs`). Make and Ninja compare times. A file with new contents and an old time, or a new header that hides another one, would stay built from the old text. Such a file makes the next build a clean one, and the log names it.
4. **Build**. It runs on the run's thread grant. A failed configure or build is a failed target with the first error of CMake, the compiler or the linker, and no test runs. A build that was cut off can leave a file written in part, which Make takes for a finished one, so the next build removes every file made since the cut-off one started. Ninja keeps a log of what it finished, so there the finished files stay.
5. **Shared compiles** (`sharing.rs`). See below. They change step 2 and step 4 only.
6. **List, run, report** (`listing.rs`, `runner.rs`, `report.rs`). One `ctest` call runs the tests side by side, so `RUN_SERIAL`, `PROCESSORS`, fixtures, locks, `DEPENDS` and `WILL_FAIL` keep their meaning. CTest's JUnit report is what is judged.
7. **Tests that clash** (`runner/apart.rs`, `clashes.rs`). Tests that write one file may pass under plain `ctest` and fail side by side. So the tests that failed beside others run once more, one at a time. One that passes then is green with a warning, and the run stores no pass. One that fails again is red with its first failure. The project's record keeps both, and later runs put them in a second `ctest` call after the first, one at a time, with the tests that need that call (`Tests::with_bound`).
   - A timeout, a `RUN_SERIAL` test, and a run with more than 20 such failures get no second attempt.
   - A test of the record counts no more when its command or a property changes in CTest's list, when it is gone, or after 30 days. One that failed alone leaves it with its first pass. Then it runs beside others again.
8. **What a pass rests on** (`inputs.rs`, `changes.rs`). `inputs.rs` gives what can be asked before a build. After it, the run hands over every file that the compilers read, as Ninja's and Make's dependency files name them: the system's headers and the compiler's own too, each with the hash of its bytes. When one of them changed or cannot be read, or the build tool names none, no pass is kept.

## Compiles that worktrees share

A new worktree would compile everything again. ccache gives it the objects that another worktree made, when the preprocessed text and the words of the call are the same.

1. **Who decides** (`wanted`). `share-compiles = false`, Windows, or a launcher of the project's own turn it off. The launcher may come from the configure words, the environment, a preset, a toolchain file or the top `CMakeLists.txt`.
2. **Which ccache** (`CCACHE`). Only the pinned one, fetched once by `fastgate_run::pinned`. A ccache on `PATH` is not looked for, so every machine runs the version that was tested. Without it the target builds in its plain folder, as before.
3. **One look for every worktree** (`sharing/paths.rs`). The build folder lies outside the checkout, so the way from it to a source would differ for each worktree. CMake gets its source folder through the link `<id>/fastgate-checkout`, and ccache makes every path below `<id>` relative. So a source is `../fastgate-checkout/…` in each worktree. The compilers' lists, their messages and the tests' output are mapped back to the checkout's own paths.
4. **One call** (`sharing/compile.rs`). CMake starts `fastgate __compile`, which starts ccache with fastgate's settings. When ccache does not end well, for any reason, the compiler runs alone and its word counts. So a full disk or a broken cache fails nothing, and an error is always the compiler's own.
5. **The mode** (`MODE`). ccache preprocesses each file to find its object. Its direct mode and its depend mode are faster and look only at the headers the last compile read, so they miss a new header that hides one of those.
6. **A change during a compile**. ccache reads the files before the compiler does, and takes a change in its first 100 ms for an older one. It starts the compiler through `fastgate __compiled`, which fails when a file of the compiler's list changed since the call began. Then nothing is kept, and step 4 compiles again.
7. **The user's `CCACHE_*` variables**. Those in `ALLOWED` reach it: the folder, the sizes, the logs and switching it off. The others, and every `ccache.conf`, do not.
8. **Another compiler**. The compilers' identity is the cache's namespace, with the `--version` of one that is a script, because ccache sees only the script's own size and time.
9. **A project that cannot be built through the link**. CMake or ccache shortens `${CMAKE_SOURCE_DIR}/../x` by its letters, which then names a folder in fastgate's home. Such a project, and one whose configure call fails, builds in its plain folder instead. The log says why, and fastgate tries the link again once a file that CMake reads has changed.

A build folder made before its project shared compiles keeps its name, and a shared build gets another one. So no folder is ever converted. The old one goes after 30 days without a run.

## How CTest's results are read

| CTest says | Verdict |
|---|---|
| passed, or failed as `WILL_FAIL` expects | passed |
| failed, crashed or timed out | failed |
| its program or a required file is missing, or its set-up failed | failed, as CTest counts it |
| `SKIP_RETURN_CODE` or `SKIP_REGULAR_EXPRESSION` matched, or `DISABLED` | skipped; when no other test was chosen, not run |
| listed, and not in the report | not run, so never a pass |

A test without a `TIMEOUT` of its own is stopped at three times the target's budget.

## What it does not see

- In a shared build: `__FILE__` in a header is a relative path, so a test that opens a file through it from a folder other than the top of the build does not find it. A source file that names `__FILE__` itself keeps its whole path and is not shared.
- In a shared build: an object with debug information may name the build folder of the worktree that made it.
- In a shared build: a header that hid another one and is deleted between ccache's look and the compiler's, some milliseconds later. A changed or a new one is seen.

- A file that a new file hides through `__has_include`, when nothing of that name was compiled before.
- A settings file outside the checkout that a toolchain file includes.
- For a kept pass: a library or a CMake package outside the checkout whose file changed while every header stayed, unless the linker's own dependency file names it.

## Depends on

- `fastgate-run`, for the pinned ccache, for the `Language` trait this crate fills, the runner contract, the case results and the thread width a target is given.
- `fastgate-workspace`, for the typed run config and for Git's list of the checkout's files.
- `fastgate-exec`, to stop waiting for a folder when the run is stopped.
- `fastgate-base`, for file locks, private files and the search for programs.
- `fastgate-diag`, for the diagnostics a run reports.
- quick-xml reads CTest's report, serde and serde_json its list and this crate's own records, and sha2 names the build folders.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-lang-cmake`). The end-to-end tests are the CLI's, in `crates/interface/cli/tests/runners/cmake.rs`. They drive the real CMake, CTest and compilers on `PATH`; without one of them each test says so and checks nothing.
