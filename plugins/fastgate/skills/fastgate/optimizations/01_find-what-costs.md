# Find what costs

Measure before you change the config, because the slowest check is often not the cause. It may only be the one that a wide line starts again.

## Two runs say where to look

| Run | Must be | If not |
|---|---|---|
| nothing changed | everything reused, in about a second on a large project | something never rests: `05_checks-that-never-rest.md` |
| one line changed | only the checks that this line can turn red | something reaches too far: this page |

```sh
fastgate run                          # until it is green
fastgate run                          # nothing changed: what ran again?
echo "" >> services/orders/src/lib.rs # one small edit
fastgate run --changed HEAD           # what ran, and how long
git checkout services/orders/src/lib.rs
```

Do the edit in a leaf, a file that little else uses. An edit in shared code is allowed to run much.

## From a check that ran to the line behind it

1. **What set the end of the run?** `fastgate analyze run <ID>` shows it under "What set its end". Only a check on that way is worth your time.
2. **Why did it run?** `fastgate why orders.database` names what changed since its last pass.
3. **Which way did the edit reach it?** `fastgate plan --changed HEAD` gives the reason beside each check: a path of its own boundary, a boundary in `uses`, a file in `reads`, a recipe or a service.
4. **Look at that line.** Ask whether the edited file could change the answer of this check.

| The reason | The line to look at | Page |
|---|---|---|
| a recipe, or `toolchain` changed and nobody touched a tool | `reads` of the recipe, and `recipes` of the group. A changed recipe is called `toolchain` in some answers | `02_recipes-that-copy-everything.md` |
| a file in its `reads` | `reads` of the group, or at the top of the boundary, where it holds for all groups | `04_reads-too-wide-too-narrow.md` |
| another boundary | `uses`. It counts at any distance | `06_boundaries-and-uses.md` |
| a service | `reads` and `args` of the service | `07_services.md` |
| its own code, but only few of its tests need the slow part | the groups under `test` | `03_split-by-what-tests-need.md` |
| the environment | `variables.keep`, and what sets that variable | `05_checks-that-never-rest.md` |

`fastgate plan` shows a check behind a recipe even when the run will answer it from its pass: only the recipe's new files can say whether something changed. So believe the run, not the plan, for such a check.

## Over many runs

One edit shows one trap. The kept runs show which one costs most:

```sh
fastgate analyze                      # the last 7 days, and what is worth doing
fastgate analyze reuse                # why checks ran again, by reason
fastgate improve                      # suggestions, the most time first
```

A reason that names the same file again and again, such as one in a copied folder, is a line in the config. A reason that names new files each time is work.

## When a group writes a lot

Read `fastgate improve --json` and look at `writes`. For example, three whole passes of `orders.browser` wrote 100, 400 and 500 MB. Matching the 100 MB pass would save 700 MB. FG6923 gives this comparison in bytes. Check whether the fixture was copied for each case or a trace was saved on every pass. Keep useful failure reports. Compare the same workload again after the change.

`fastgate analyze time --by target --full --target orders.browser` shows the overall total. A group can pass in a failed command, so filtering the command result does not separate group outcomes. A counter covers builds too. It cannot name the files or predict a time saving.

## Compare fairly

- The same edit, twice before and twice after. The first run after a change of the config builds more than the next ones.
- Say which build was cold. A cold build says nothing about the config.
- The seconds from the command to the verdict count. The times of single checks overlap.
