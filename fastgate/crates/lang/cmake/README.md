# fastgate-lang-cmake

Holds everything fastgate knows about CMake and CTest, behind the run crate's `Language` hook, so the run crate never names them.

## Public API

| Item | What it gives |
|---|---|
| `Cmake` | the run's `Language` for the tests of a C or C++ project. `Cmake::new` takes the project's folder of CMake builds in fastgate's home, made only when a target asks for it, and the home's folder of fetched programs. The CLI registers it |
| `stand_in` | the work of `fastgate __compile` and `fastgate __link`, which CMake starts in place of each compiler and linker of a shared build, and of `fastgate __ctest-lanes`, which holds two calls of CTest at once. The CLI asks it first in `main` |
| `Builds` | the type of that folder's maker |
| `folders` | the build folders on the disk, for `fastgate cache`: `list` gives each with its checkout, size and last use, and `prune` removes the ones nobody uses, or says which. `shared` gives the size of the compiled files that worktrees share |

## A run

1. **Folder** (`folder.rs`). Each checkout and each set of options (the source folder, preset, build type, configure words, compilers and the environment CMake reads) has a build folder of its own, so nothing is built in the source tree and two configurations never share an object. A run holds the folder's lock from its configure call to its last test. A folder goes when its checkout is gone, or after 30 days without a run, and never while a run has it, by the rule for every build folder in the home (`fastgate_base::fs::upkeep`; `folder/upkeep.rs` adds the shared compiled files).
2. **Configure** (`build.rs`). It runs only when something it read changed. Another CMake, compiler or settings file empties the folder. A changed `CMakeLists.txt` or `*.cmake` file drops CMake's cache alone, because the cache keeps the old defaults of `option()` and `set(... CACHE)`. Files that came or went only configure again, for `file(GLOB)`. CMake tells no build tool which files the project's own calls read, such as `file(STRINGS)`, `file(READ)` or `if(EXISTS)`, so each configure writes a trace of its commands and `asked.rs` keeps the files and folders they name, ignored ones too. A change there drops CMake's cache. A program that the project starts with a path in the checkout may read any file there, so then every changed file configures again, unless `configure.reads` and `configure.looks` in `languages/c.yaml` name what such programs read (`asked/promise.rs`): then only those files, and what is at the paths it looks for, do, beside what the trace names, unless a link sits where its globs reach, because the walk records a link, not what it leads to. Such a change, and a new or changed list, drops CMake's cache too, because the program may have set a cached value from what it read. The generator is Ninja when it is installed, unless the words, the environment or a preset name one.
3. **Changes that file times do not show** (`changes.rs`). Make and Ninja compare times. A file with new contents and an old time, or a new header that hides another one, would stay built from the old text. Such a file makes the next build a clean one, and the log names it.
4. **Build**. It runs on the run's thread grant. A failed configure or build is a failed target with the first error of CMake, the compiler or the linker, and no test runs. A build that was cut off can leave a file written in part, which Make takes for a finished one, so the next build removes every file made since the cut-off one started. Ninja keeps a log of what it finished, so there the finished files stay.
5. **Shared compiles** (`sharing.rs`). See below. They change step 2 and step 4 only.
6. **List, run, report** (`listing.rs`, `runner.rs`, `report.rs`). One `ctest` call runs the tests side by side, so `RUN_SERIAL`, `PROCESSORS`, fixtures, locks, `DEPENDS` and `WILL_FAIL` keep their meaning. CTest's JUnit report is what is judged.
7. **Tests that clash** (`runner/apart.rs`, `clashes.rs`). Tests that write one file may pass under plain `ctest` and fail side by side. So the tests that failed beside others run once more, one at a time. Before that second attempt, the regular files the first call made in those tests' working folders inside fastgate's own build folder are removed and named in the run log (`runner/leftovers.rs`), because a test that lost may leave a file it will not start over, such as a stored key. A working folder of more than 5,000 entries, such as the root of a large build, is not walked on each run and keeps them. A file that was there before stays, even if the first call changed it, and nothing is removed when a test tried again runs after, or needs a fixture of, a test outside the second attempt. One that passes then is green with a warning, and the run stores no pass. One that fails again is red with its first failure. The project's record keeps both, and later runs put them in a second `ctest` call, one at a time, with the tests that need that call (`Tests::with_bound`). That call runs while the first one does, at one of its width, under one producer, `fastgate __ctest-lanes` (`runner/lanes.rs`), when the two calls share nothing CTest would keep apart within one call (`Tests::may_overlap`). Each call counts with the set-up and clean-up tests CTest adds for the fixtures its tests need. None of those tests may run alone (`RUN_SERIAL`), ask for `RESOURCE_GROUPS` or more than one core (`PROCESSORS`), as each call would grant them all, and the two calls may share no test, no `RESOURCE_LOCK`, no required fixture and no order either way. A known clasher may still meet the test it clashes with, which the record does not name, so a failure in either call that may be a clash runs once more alone before it counts. One that loses there and passes alone is recorded to run after the others from then on, so that second attempt happens once and later passes are kept again. A test that failed alone too, or whose name another test shares, keeps the second call after the first.
   - A timeout, a `RUN_SERIAL` test, and a run with more than 20 such failures get no second attempt.
   - A test of the record counts no more when its command or a property changes in CTest's list, when it is gone, or after 30 days. One that failed alone leaves it with its first pass. Then it runs beside others again.
8. **What a pass rests on** (`inputs.rs`, `changes.rs`). `inputs.rs` gives what can be asked before a build. After it, the run hands over every file that the compilers read, as Ninja's and Make's dependency files name them: the system's headers and the compiler's own too, each with the hash of its bytes. When one of them changed or cannot be read, or the build tool names none, no pass is kept.

## Compiles and links that worktrees share

A new worktree would compile and link everything again. fastgate's own cache gives it the objects and programs that another worktree made, when the compiler, the words of the call and every file the call read are the same.

1. **Who decides** (`wanted`). `share-compiles = false`, Windows, a relative entry of the target's `PATH`, or a compiler or linker launcher of the project's own turn it off. A compiler finds the programs it runs from the folder the build starts it in, so through a relative entry no identity can name them. The launcher may come from the configure words, the environment, a preset, a toolchain file or the top `CMakeLists.txt`.
2. **One look for every worktree** (`sharing/paths.rs`). The build folder lies outside the checkout, so the way from it to a source would differ for each worktree. CMake gets its source folder through the link `<id>/fastgate-checkout`, and `fastgate __compile` makes every path below `<id>` relative. So a source is `../fastgate-checkout/…` in each worktree, and `__FILE__` in a header gives the same text in each. The compilers' lists, their messages and the tests' output are mapped back to the checkout's own paths. A source that names `__FILE__` itself keeps its whole paths, so its object serves its own worktree alone.
3. **The calls it takes** (`sharing/compile/words.rs`). One source, `-c`, `-o` and `-MD -MF`, and only words it knows. Modules, precompiled headers, profile data, LTO, plugins and the like run the compiler alone, with the reason in the build's count.
4. **The key** (`sharing/compile/cache.rs`). The compiler's identity (its own bytes, the programs it says it runs and its version, `sharing.rs`), the language, the words, the variables that change what a compiler does, and the source's bytes. With debug information, the build folder joins it, because the object names that folder.
5. **A hit** (`cache.rs`, `looks.rs`, `probe.rs`). Each record under a key lists every file the compiler's dependency list named, with the hash of its bytes, and the looks: for each name an `#include` asked for, which folders of the search held a file of that name. A record fits when every file has the same bytes and every look gives the same answer, so a new header that would now be found first, by `#include`, `__has_include` or a computed name, is a miss.
6. **A change during a compile** (`settled.rs`, `store/clock.rs`). The file system's own clock gives the compile's start. An object is kept only when every file it read, every link on their way or at their end, and every link those lead through, and every folder a look listed, even one that holds a file it read, with every link on the way to such a folder, has a modification and a change time strictly before that start, and lies on a local file system. Otherwise the compiler's own object counts, and nothing is kept.
7. **The store** (`sharing/store.rs`). Objects by the hash of their bytes, kept by a reflink or a hard link and taken by a reflink or a copy whose hash is checked, so an object changed in place through a link is never taken. One compile per key on the machine at a time. Past 5 GiB the store starts empty again. A store that cannot be used leaves every call to the compiler, and the log says why.
8. **A project that cannot be built through the link**. CMake shortens `${CMAKE_SOURCE_DIR}/../x` by its letters, which then names a folder in fastgate's home. Such a project, and one whose configure call fails, builds in its plain folder instead. The log says why, and fastgate tries the link again once a file that CMake reads has changed.

9. **Links** (`sharing/link/`, `sharing/kept.rs`). CMake starts each link of a program or shared library through `fastgate __link`, which runs it through the same store and race rule as a compile (`kept.rs` holds both). The key is the driver's identity with its linker's: the linker that `-Wl,--version` names, by its version line and the bytes of its programs. A driver whose linker is of no kind fastgate knows (GNU ld, gold, LLD, mold) links alone. A word that picks another linker or target, such as `-fuse-ld` or `--target`, links alone. The key also holds every word and the variables a linker reads, such as `LD_RUN_PATH`; `COLLECT_LTO_WRAPPER`, which names a program the key cannot see change, links alone. The linker writes the list of every file it opened through `--dependency-file`, and the record holds each with its hash. The looks give, for each library a `-l` names and each file the list shows, which folders held a file of that name: the `-L` folders, and where the linker finds a library that another one needs: the rpath folders, those of `LD_RUN_PATH` and `LD_LIBRARY_PATH`, and the folders each shared library it opened names in its own `RUNPATH` or `RPATH`, read from its dynamic section with `$ORIGIN` as its folder, and for a link to the library also as the folder the link leads to; then the driver's own search. So a library or a start file that would now be found first is a miss. An rpath word or a loader variable with a part the linker fills in, such as `$ORIGIN`, a library's runpath with another such part, such as `$LIB`, and an input that is not an object or a library, which may be a linker script, link alone. Only linker options known to read and write no file of their own are taken, so a linker script, a map file or `--build-id=uuid` links alone. A linker that writes no such list links alone. A link whose words name the build folder, such as an rpath into it, serves its own worktree alone.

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

- In a shared build: `__FILE__` in a header is a relative path, so a test that opens a file through it from a folder other than the top of the build does not find it, and fails. The store gives the same object the bare compiler makes with those words. A source file that names `__FILE__` itself keeps its whole path and is not shared.
- In a shared build: a `__has_include` or `__has_embed` whose name a macro gives may answer for a file that was not there, so such a compile is never kept.
- In a shared build: a folder on the way to a file that is renamed and put back during a compile, when no link on the way changed. Folder times change too often to be read.
- In a shared build: a library that another one needs, found through a folder that only `/etc/ld.so.conf` names, when a new file of its name comes into an earlier such folder. Those folders change when the system's packages do.
- In a shared build: a shared library a compiler loads, such as clang's own LLVM library, when its driver and its version text stay the same.

- A file that a new file hides through `__has_include`, when nothing of that name was compiled before.
- A settings file outside the checkout that a toolchain file includes.
- For a kept pass: a library or a CMake package outside the checkout whose file changed while every header stayed, unless the linker's own dependency file names it.

## Depends on

- `fastgate-run`, for the `Language` trait this crate fills, the runner contract, the case results and the thread width a target is given.
- `fastgate-workspace`, for the typed run config and for Git's list of the checkout's files.
- `fastgate-reuse`, for the globs and looks of `configure`, and for the type of what a build read.
- `fastgate-exec`, to stop waiting for a folder when the run is stopped.
- `fastgate-base`, for file locks, private files and the search for programs.
- `fastgate-diag`, for the diagnostics a run reports.
- quick-xml reads CTest's report, serde and serde_json its list and this crate's own records, and sha2 names the build folders.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-lang-cmake`). The end-to-end tests are the CLI's, in `crates/interface/cli/tests/runners/cmake.rs`. They drive the real CMake, CTest and compilers on `PATH`; without one of them each test says so and checks nothing.
