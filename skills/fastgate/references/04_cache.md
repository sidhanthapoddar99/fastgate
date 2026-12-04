# When a pass is reused, and what invalidates it

fastgate can reuse a stored pass instead of running a check again. It stores passes for whole test targets and eligible native units with zero findings. Clippy records package coverage. rustfmt also keys the selected file set.

## When reuse is on

| Command | Reuse |
|---|---|
| `fastgate gate` | The test rung reuses passes by default. Native reuse follows the global `[cache] tree` setting. `--tree-cache` selects question trees for this gate. `--no-cache` (alias `--rerun`) and `--delta-git <ref>` bypass reuse. `CTL_MERGE=1` runs fresh unless the clean checkout qualifies for `--landing-reuse`. `--git <worktree>` reuses as a gate inside that worktree does, from the same passes |
| `fastgate run` | on by default for targets with `cache-inputs = "declared"`. A target without it is traced, and so reused, only with `--cache` or `[project] deterministic-apart-from-traced-inputs = true`. `--no-cache` (alias `--rerun`), `--filter`, `--case` and `CTL_MERGE=1` turn it off. `--verify-warm-tools` and `--use-warm-tools` also run fresh |
| `fastgate lint` | follows the global `[cache] tree` setting. `--no-cache` and `CTL_MERGE=1` bypass reuse |
| `fastgate typecheck` | follows the global `[cache] tree` setting. `--no-cache` and `CTL_MERGE=1` bypass reuse |

Reuse also needs the memory guard (`FASTGATE_GUARD=required`, the default), because a pass is only trusted from a run inside its systemd scope. A run with the guard off always runs fresh. A run also runs fresh when the project is not in a Git checkout. Each target's `why` names the reason.

A `fastgate run` that may reuse a pass, because some selected target's settings allow it, holds its checkout's lock exclusively while it looks passes up, so nothing changes the checkout while its inputs are checked. It shares the lock from the moment it starts a command, because the command may take the lock too, as CTL's test scripts do. Each pass it stores is still checked against its inputs before and after its command, and a changed input refuses the pass. Any other run shares the lock from the start.

- A run that finds the lock held exclusively waits for the holder to end and prints `another run holds this checkout; waiting for it to end`.
- A run that finds it shared, such as a run beside another run's command, runs fresh at once with "another process holds this checkout, so reuse could not lock it".
- A run started inside a process that holds the lock exclusively, such as a script that took it, would wait on itself, so it takes no lock and runs fresh.

`--no-cache` reads no stored verdict, stores none and prunes nothing: `fastgate run --no-cache` skips the automatic prune on exit. Build caches, such as Go's build cache and Cargo's `target/`, are not verdict stores, so they still fill.

## Native checks and the tree cache

Set `tree = "on"` under `[cache]` in the global `fastgate.toml` to reuse verified native passes. A native check records its version probe and the files it actually consults. A later hit uses the stored version, counts and coverage without starting the checker or its version probe. A changed-scope request can use a verified full-scope pass when its coverage includes the requested files.

`tree = "shadow"` runs the checker fresh while recording and comparing. `tree = "off"` is the rollback setting and uses the earlier declared-input cache for eligible units. A refusal to prove a tree pass leaves the check fresh. The configured dmypy warm lane can supply its own verdict after the tree lookup.

A Clippy unit shares a tree pass across checkouts when it declares `path-independent = true` and Fastgate recorded it in an empty build directory that it created. The shape can only ask about the kind of that directory. A recorded read or listing beneath it keeps the pass local. Identical lint and typecheck units need the declaration on both targets. Each checkout keeps its own Cargo build directory. To reuse the cold pass, the receiving checkout needs a verified private directory on the same kind of filesystem, or a verified place where Fastgate would create one. The receiving directory may already contain build output.

A tree key binds proof rules, effective launch settings and recorded inputs. Fastgate versions can share passes under the same proof version. The earlier store still binds the fastgate binary. A sampled native tree hit runs fresh and quarantines its recipe if the new result disagrees.

A tree hit from another checkout samples at a minimum of 5% until the project and recipe have 100 clean, verified cross-checkout reruns. A missing or unreadable history keeps the higher rate. After qualification, the ordinary sample setting applies. Gate JSON reports `cross_checkout_credits` for the invocation, counting each credited file in a per-file target. The optional pre-gate listener records partial cumulative totals in Insights.

## Test targets and the tree cache

With global `[cache] tree = "on"`, eligible whole command targets record the files they consult under the closed recorder. The first run can teach the question shape. A later complete run can store the passing result. Revisiting earlier input bytes can reuse their own pass even after a different input state has run. An all-hit run can report the saved counts without taking a test grant or refreshing its records.

A recorded command can create and remove files in its verified private TMPDIR. Fastgate uses one stable scratch directory per checkout and target. It verifies the directory is empty before launch and before a cache hit. If verification fails, the command runs fresh with the lease TMPDIR. To reuse the pass, the recorder must prove how the command made those files. Files read through generated symlinks still count as inputs when they live outside that directory. An entry imported by rename or hard link from outside the directory prevents reuse. A proved directory handle used only for path lookup is keyed by directory identity. The recorder still records the paths opened through the handle. A listing or a metadata read needs its own answer.

`path-independent = true` lets the tree cache share a command pass across checkouts of the same project, including JUnit and per-file commands. Set it only when the verdict is independent of the spelling of the checkout and scratch paths, and of inode numbers, times and directory listing order. For example, a command that uses `TMPDIR` to hold an absolute Unix socket path may behave differently in a longer checkout. The default keeps the command's pass local to its checkout. `cache-inputs = "declared"` names an input contract for the earlier cache. Use the separate path declaration for cross-checkout tree reuse.

A JUnit command also needs its fresh report to prove zero retries before it can store a pass. An incomplete trace, a socket the command did not bind, and a report with unknown retry counts leave the target fresh. An authenticated sampled failure refuses its proved key or quarantines the recipe if the key cannot be proved.

Rust and Go tests run fresh with `tree = "on"` until their recorded builds can prove the link from source inputs to the exact test executable. Targets with shared preparation, parts, or a configured result-cache clock TTL also run fresh in this mode while their proofs are unavailable. CTL’s internal test-binary cache still uses the earlier store.

The native gate builds with Cargo and takes a fresh embedded nextest inventory before crediting Rust cases. A case pass binds the executable's path and content, the live runtime inputs including libraries and fixtures, and its environment. A changed executable runs its cases fresh. The named mode assumes case verdicts are independent of scheduler slots, run and attempt IDs, runner-set thread counts, and Fastgate's verified case lease ID. The certificate preserves the provenance of those settings. Other environment values remain inputs. A sampled case that fails disables cutting for the target. A refused recording leaves the ordinary verdict in place.

A gate can credit the selected native units and command tests from the tree before starting their workers. With the tree off, eligible tests use the earlier store. The supervisor runs the built-in check in process, starts the declared hook in its own grant if present, and writes no pass records. If a selected unit or test needs work, the gate uses its usual lanes.

On a landing, the native supervisor holds the checkout exclusively and checks its exact merged base. Credits use verified question-tree passes under 14 days old, with live inputs and clean store marks. External files are hashed. Passes that relied on external file age or an operational reason outside the landing allowlist run fresh. Rust cases also need the fresh inventory and executable checks, isolated cases and zero retries. A landing reruns a uniform 1 % of the credited Rust cases and the oldest pass. A disagreement on a matching executable and inputs stops the landing and quarantines that pass. The repository hook runs fresh.

Each landing draws a uniform one-percent case sample, rounded up, and reruns the oldest eligible case. Whole units sample at 5% until 100 clean landing samples, then at 2% under 15 seconds or 1% otherwise. The separate cross-checkout floor still applies. `FASTGATE_CACHE_SAMPLE_BPS` can raise those floors. A disagreeing sample fails the landing and quarantines its recipe. `ctl merge` uses the full fresh path every 25th landing, and the release publisher uses that path before publishing.

## How fastgate knows a pass's inputs

A pass is valid only while its inputs are unchanged, so fastgate must know every input. It learns them in one of two ways.

**Traced, with the earlier store.** Without `cache-inputs`, fastgate records the files the command read, with strace, and rechecks those files on the next lookup. When the trace cannot prove the inputs, the target is `unkeyable` and runs fresh every time, for example when the command writes to a file it also read. It stays `unkeyable` after such a trace until it declares its inputs, because the declared key covers only the files its rules select. Traced reuse needs strace on the machine. `fastgate run` traces only with `--cache` or `deterministic-apart-from-traced-inputs`, because a trace changes how a program that uses ptrace runs: LeakSanitizer fails or spins, and a test that starts a debugger fails. Declare the inputs of such a target. The gate's test rung traces a target without declared inputs by default.

**Declared, with the earlier store.** `cache-inputs = "declared"` on a target is a promise that its selection rules name every checkout file it reads. The inputs are then the paths the rules select for the target, the lockfiles and toolchain files, the config files fastgate read, and the tool programs found on `PATH`. Set it only when the promise holds: a file the target reads but no rule selects for it can change without invalidating the pass. Rust and Go targets are reused only through declared inputs, because a warm build does not reread every source behind an existing binary.

Files inside the checkout are compared by content, mode and owner. Files outside it, such as installed tools, are compared by file identity (device, inode, size and times), not by content.

## What is in the key

A lookup matches a stored pass only when all of these are equal:

- the proof version for tree passes, or the fastgate binary for passes in the earlier store;
- the target's name and its settings in `fastgate.toml`;
- the project's path inside the repository;
- the effective environment, including `PATH`, unknown inherited variables and explicit target or preparation step `env` values. The key replaces the checkout path with a placeholder so moving the checkout alone does not change it.

`fastgate run`, `fastgate gate`, standalone `fastgate lint` and `fastgate typecheck`, and `fastgate audit` (including `--prepare`) remove inherited session variables before launch. Examples include terminal IDs, `OLDPWD`, `SHLVL`, `INVOCATION_ID` and mise's interactive shell state. A shell may set its own depth after launch. Changes to these inherited values alone no longer cause a miss.

Add exact inherited names with `cache.strip-session-env`. Explicit values set in a target or prepare step's `env` still reach that workload and enter its key. An audit can name a stripped variable in `target.<name>.audit.environment` only if the target sets it explicitly. `fastgate check` reports inherited names without values and counts non-shell names that can still affect the key.

The branch and the commit are not in the key. Two commits with the same inputs share one pass.

## What stops a pass from being reused

- Any change to the key above.
- A changed input file, lockfile or tool program.
- For Rust, a changed or missing test binary. The pass records each test binary nextest listed, with its content digest.
- A pass older than 30 days, or one `fastgate cache prune` removed. A JUnit pass in the earlier store also needs its original run’s report, so pruning that run’s folder ends that pass.
- A JUnit target stores a pass only when its report proves zero retries for every case. A report without retry counts still gives the verdict, but the target runs again next time. `bun test`'s JUnit report carries no retry counts, so a JUnit bun target is never reused. `07_flaky-and-slow.md` § A case that passed only after a retry lists the reporters that do write them.
- A sampled check. In the earlier store, a small share of hits run again anyway: `FASTGATE_CACHE_SAMPLE_BPS` sets the share in basis points, and `fastgate run --help` shows the default. When the fresh run fails or is flaky, fastgate writes a disable marker, and the target's cache stays off until someone runs `fastgate cache enable`.

## Reading the decisions

- `fastgate run --why --verbose` prints a `cache <target> — <reason>` line for each target. `fastgate run --json` carries each decision as `decision` and `why`.
- `fastgate gate --json` lists them in each applicable rung’s `details.cache`: `target`, `decision` (such as `hit`, `miss` or `unkeyable`) and `why`. Native notes also report the proof lane and `validate_ms`.
- `fastgate why <target> --run <id>` reads the explanation a past run kept.

## Making a target reusable

A bun suite as one whole command, with declared inputs. The whole command is one case. Its `budget` is optional: without one, only `timeout` limits the command.

```toml
[target.test]
runner = "command"
command = ["bun", "test"]
cache-inputs = "declared"
budget = "2m"     # optional: the whole command must finish within it
owns = ["src/**", "test/**", "package.json", "bun.lock", "tsconfig.json"]
```

With the earlier store, the second identical run shows `decision: hit`. The tree may need another run to learn its shape before it can store a pass. Keep `junit = true` instead when per-case judgment matters more than reuse.

## Disabled caches and retention

- `fastgate cache status` lists the stored bytes by project, and each disabled target or warm tool with the reason and time.
- `fastgate cache enable <name>` clears one disable marker. Run it only after you have found why the sampled run disagreed, because the cause may be a real flaky test, and ask the user first. Passes saved before the marker are not reused after it.
- `fastgate cache prune` previews what the retention limits would remove, and `--apply` removes it. The limits live in the global `fastgate.toml` in the fastgate home, under `[cache]`: `keep-days`, `max-pass-bytes` and `max-trace-bytes`.
