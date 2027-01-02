# Write tests that can keep their pass

The other pages repair the config. This one repairs the tests. A test whose result depends only on files answers from its last pass. A test that also depends on a clock, a running service or its own output runs every time, and no config can change that.

## Ask fastgate first

```sh
fastgate improve                    # what comes back, and what it costs
fastgate analyze reuse              # why checks ran again, by reason
fastgate run                        # twice: what ran the second time?
```

| You see | The cause in the tests | Section |
|---|---|---|
| one group never reuses a pass, and its reason names Docker, a remote or `reuse: false` | a few tests need something live, and all others wait in the same group | Keep live tests apart |
| the same check is red and green at the same commit | the result depends on time, order or chance | Same files, same result |
| FG6923: a group writes a lot in its runs | fixtures copied for each test, traces of every test, a dump for each failure | Write little |
| FG6924: each edit of one package builds many others again | tests stand in a package that depends on the edited code, and don't use it | Rust: tests where their code is. The package itself: `08_rust-builds.md` § A package that many use |
| a pass ends when a file changes that no test uses | a test lists or reads a whole folder | Open only what you test |
| FG6925: a check misses its pass and no file changed | a variable, a tool or a setting is new each time | Take nothing from the shell |

FG6926 names a recipe whose files no test opened. That one is repaired in the config: `02_recipes-that-copy-everything.md`. FG6927 to FG6929 are repaired there too, and each names the line to write or to take out. FG6930 is repaired in the package that it names: `08_rust-builds.md` § A package that watches Git.

Repair only what one of these shows. A test that nobody waits for needs no rewrite.

## Keep live tests apart

A group keeps a pass as a whole. One test that asks a running Docker takes the pass away from the 300 beside it.

```python
# slow: tests/test_deploy.py, all in the group `unit`
def test_names_the_image(): assert image_name("api", "1.2") == "api:1.2"
def test_starts_the_container(): subprocess.run(["docker", "run", "--rm", image_name("api", "1.2")], check=True)
```

Move the second one to its own folder, and give that a group:

```yaml
# .fastgate/boundaries/api.yaml
paths: [services/api/**]
language: python
test:
  unit:
    files: [services/api/tests/unit]      # files only: rests
  docker:
    files: [services/api/tests/docker]    # runs each time, and is short
    reuse: false
```

- Test the decision apart from the call. `image_name` needs no Docker. Most "live" tests check a text, a command line or a parsed answer.
- When every call goes to a fake, say so with `container-images: []` (`references/04_reuse.md` § Containers). Then the group rests too.
- Keep the live tests. A fake that nobody compares with the real thing proves little.

## Same files, same result

A red run ends every pass over the same files, and a pass that needed a second try is never kept. So one unsteady test costs its whole group.

| The test uses | Write instead |
|---|---|
| the date or the time | pass the clock in, and give it a fixed moment |
| `sleep`, then a look | wait for the state itself, with one deadline |
| random input | a fixed seed, printed when the test fails |
| a fixed port or folder | a free port, and the temporary folder of the test tool |
| the order of a folder, a map or a query | sort before you compare |
| what an earlier test left | its own setup |

Before you call a test unsteady, compare the two runs: `fastgate improve` names one that was red. A service that was off or a tool that was missing is a setup fault, and the test did its job.

## Write little

Each run writes again what a test writes. 40 MB for each of 25 cases is 1 GB for each edit, on every worktree.

- **Read a fixture where it lies.** Copy only the file that the test changes. When a whole folder must be writable, make one copy for the group and link or reset it for each case.
- **Record traces, videos and dumps only in a run that looks for a failure.** Playwright's `trace: "retain-on-failure"` records every test and deletes the trace when it passes, so it writes as much as `on`. Keep it `off`, and switch it on with a variable of the test script.
- **On red, keep the first report.** When 200 cases fail for one cause, 200 dumps say the same.
- **Make a large file sparse or smaller** when only its size matters: `f.truncate(size)` instead of writing zeros. Check that the code under test doesn't need real blocks.
- **Write to the temporary folder, never into the project.** A file that changes in the project during a run also takes the pass away (`05_checks-that-never-rest.md`).

`fastgate improve --json` has the bytes under `writes`, apart for green and red runs. They include what the build wrote, and they name no file. To find the file, run the group once and look at the temporary folder and at `git status --short --ignored`.

## Rust: tests where their code is

Cargo links a test program again when anything below it changes. So an edit in `render` builds the programs of every package that depends on `render`, whichever tests they hold.

```text
slow                                      fast
crates/cli/          depends on render    crates/cli/          depends on render
  tests/integration/                        tests/integration/
    flags.rs     doesn't use render           screens.rs
    config.rs    doesn't use render       crates/args/         doesn't depend on render
    screens.rs                              src/  tests/
                                              flags.rs  config.rs
```

After an edit in `render` the tests in `args` stay as they are: not built, not run, not written.

- Move code and its tests together. A new package that still depends on `render` wins nothing.
- **More programs are not the aim.** Two test programs in one package are both linked after each edit of it, so join those (`08_rust-builds.md` § Fewer programs to link).
- Look at what the edited package really reaches: `cargo tree --workspace --invert render --edges normal,build,dev`.
- Do it for a package that is edited often. For the rest the split costs more work than it saves.

## Open only what you test

- Name the file: `testdata/orders/cancel.json`, and not a walk over `testdata/`. A test that lists a folder depends on every name in it.
- Don't read the project's own `README.md`, lockfile or `package.json` in a unit test, unless that file is what you test.
- Compare the part that matters. A test over a whole generated file is red after each change of that file.
- In Rust, `include_str!("../fixtures/a.json")` with a plain path counts one file. A path that a macro builds can count a whole folder.

Then the config can say it: `reads` (`04_reads-too-wide-too-narrow.md`), or `data-readers` for Rust and C tests, so that an edit of one fixture runs only its readers.

## Take nothing from the shell

A variable that a test sees counts, so a new value ends the pass. Set what the test needs in the test itself, or in `env` of its group. Don't read `HOME`, `USER`, `PATH` or a session number to build an expected value. When the reason names `PATH`, it says which folders were added, removed or moved. Take them out of the shell setup, or start each terminal and each agent from the same one.

**Never hide a variable or a tool from fastgate because its reason comes back.** When it can change the result, the run was right.

## Prove it

1. Count the tests before and after. The sum must be the same.
2. Run twice. The group that you repaired says `reused from the last pass, nothing ran`.
3. Break the code that a moved test guards, and see it red.
4. For writes, compare `written_bytes` of the same edit before and after.
