# Optimizations: a config or a test that is right can still be slow

A config with a trap in it is green, so nobody notices. It only runs far more than an edit needs. On one large project a change of one line took 107 seconds, and 4 of them were its own tests. The rest were two groups that a recipe started again after every edit. Four lines of config brought it to 10 seconds, with the same 3,374 tests green.

Each page here shows one trap: how to see it, the config that has it, the config without it, why that is faster, and how to prove it. `references/` says what a key means. These pages say which way of using it is fast.

## The check

Go through it after you wrote or changed a config, and when an edit takes longer than it should. It takes a few minutes. Shared config edits count immediately. Commit changes to `.fastignore` first.

1. **Change nothing.** Run `fastgate gate --all` twice. The second one must answer every check from its last pass. Don't use `fastgate run --all` here, because it also starts the groups with `when: asked`. For one that ran again: `05_checks-that-never-rest.md`.
2. **Change one line,** in one source file of each part of the project, and run `fastgate run --changed HEAD`. For each check that ran, say in one sentence how the line could turn it red. When you can't, that check is the trap: `01_find-what-costs.md` finds its cause.
3. **Compare with the project's own command** for the same change. fastgate may take up to a tenth of a second longer, and never seconds.
4. **Count the tests and the files.** A config is also fast when it checks less than before. `11_after-a-config-was-rewritten.md` says how to compare.
5. **Break something** in each part, and see it red. Then undo it.
6. **Ask for suggestions,** once the project has a few days of runs: `fastgate improve`. When it names the tests and not the config, open `12_tests-that-keep-their-pass.md`.

Name in your reply what you measured: which edit, the seconds before and after, and the number of tests in both.

## The pages

| Page | Open it when | Its purpose |
|---|---|---|
| `01_find-what-costs.md` | a run is slow and you don't know why | from a slow run to the one line of the config behind it |
| `02_recipes-that-copy-everything.md` | tests run again after every edit, and a recipe stands before them | a recipe with `reads: ["**"]`, large copies, output that is new each time |
| `03_split-by-what-tests-need.md` | one group holds many tests, and few of them need the slow part | give the tests with an expensive need a group of their own |
| `04_reads-too-wide-too-narrow.md` | you write `reads` | wide enough to see every edit that matters, and no wider |
| `05_checks-that-never-rest.md` | a check runs although nothing changed | what stops a pass from being kept or found |
| `06_boundaries-and-uses.md` | an edit in shared code runs the whole project | how to cut the code, and what `uses` costs |
| `07_services.md` | tests with a database or a container are slow | one server for all, cheap copies, no server that nobody needs |
| `08_rust-builds.md` | a Rust project builds more than once, or tests every crate | one build for all groups, and only the crates that an edit reaches |
| `09_lint-format-types.md` | lint or type check takes long or runs twice | one call for each folder, and generated code left out |
| `10_long-suites.md` | one check sets the end of every run | cut it, give it threads, or take it off the daily path |
| `11_after-a-config-was-rewritten.md` | a config was rewritten, or its groups were cut anew | prove that it checks the same, and reruns no more |
| `12_tests-that-keep-their-pass.md` | you write tests, or a check runs again although its config is right | tests that depend on files only, write little and build little |

## Rules behind all of them

- **A check should run only when the edit could change its answer.** Every trap here breaks this rule in some way.
- **Fix the cause where it is,** not where the time shows. Tests that run again because of a recipe are not slow tests, and no line of config rests a test that asks a live service.
- **Never buy speed with a missing file.** An edit that no check sees gives a green that is wrong. When you make `reads` narrower, prove it with an edit that must turn the check red.
- **Write no number of threads or memory.** fastgate measures both (`references/15_test-speed.md`).
