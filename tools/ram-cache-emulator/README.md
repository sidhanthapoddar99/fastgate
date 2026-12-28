# RAM cache emulator

Estimate disk writes for Rust edits under different cache rules. Run from this
folder with Python 3.11+ and the standard library. No compiler runs.

```sh
python3 -I emulator.py compare --rules old scratch
python3 -I emulator.py compare --project ruff --kind mixed --trees 8 --edits 48 --cap 128 --json
python3 -I emulator.py check
python3 -IB -m unittest discover -s tests
```

The default day visits four worktrees in order 1, 2, 3, 4, 1. Each starts
with a warm disk seed. RAM starts empty and the cache gets a quarter of
the host. Use `--kind small` for a narrow edit, `shared` for a wide one,
`mixed` for one wide in four, or `burst`, `switch`, `hot` or `random` for
other rotations. Mixed, burst and hot draw wide positions independently
of the tree order. Try several seeds with `--seed` (default 913). Use `--parallel 2` for pairs of like edits,
or `--cap 32 --stress held` for 10 GiB of outside pressure on eight CPUs.

Omit `--rules` for all rules. `old` models 0.10.0. `scratch` gives a new
owner temporary RAM when the full claim fails. `drop-new` releases the
newest idle owner first. A discard costs zero by default. A save charges the full
copy. Write GB includes saves, rebuilds, linked programs, other output and incremental
writes. A RAM hit means at least one active name landed in RAM. Peak counts
sessions before retirement, held is the final amount and claim includes
pending reservations. These exclude process memory.

**Limits.** A difference up to 10% is a tie. This cannot predict elapsed
time or establish that sharing a build is safe. Validate a promising rule
with a real build, including the next return after discarding a session.

## Price a return after a drop

```sh
python3 -I emulator.py compare --rules old scratch roll lru --trees 8 --kind mixed --edits 1000 --drop-price 0.5
```

`lru` releases the least recently used worktree. `roll` releases the owner
of the oldest retained session, even if that tree just used a different package.

`--drop-price` is a nonnegative multiplier. At 1, each extra package rebuilt
on the next visit costs its full disk output (incremental, linked and other
GB). At 0.5, charge half. A package changed repeatedly in RAM counts once.
A save or a disk write refreshes its seed. The next visit pays only for
dropped changes outside that visit's normal edit. No return means no cost.

This assumes each active package changed, the next build needs every stale
package and the rebuild refreshes its disk seed. The charge leaves placement
unchanged. Git scenarios use package sizes. Synthetic days use compiler
names and split link and other bytes in proportion to incremental output.
The `rebuild` field gives extra GB, already included in `gb`. For a fixed
day, multiply the extra GB at price 1 by any price and add the free total.

## Add a rule

Put one function in `rules.py`. Its name becomes a CLI choice, with underscores
turned into hyphens. For example, to cap each claim at a quarter of the budget:

```python
@rule
def quarter(req):
    return Choice(min(req.spare, req.limit / 4))
```

Then run `python3 -I emulator.py compare --rules old quarter`. Request
sizes are decimal GB. Rules see the grant left after process headroom,
free cache space and past use. The model reveals actual writes after selection.

## Check the model

`check` replays 48 measured totals for fastgate, Ruff and regex. It exits 1
for an error over 10% (over 0.03 GB below 0.3 GB) or a reversed or tied
prediction when the measured change exceeds 10%. The check tests placement
given measured sizes and grants. It cannot validate forecasts of those inputs.

The data files give each compiler name's seed, retained and incremental bytes.
The separate wide controls use GB and add a fourth value for save credit.
The cases supply direct rotations, outside CPU samples, and fixed grants with
a scoring flag so warm-up turns still affect later decisions.

## Commit scenarios

```sh
python3 -I emulator.py compare --repo /path/to/repo --rules old scratch
python3 -I emulator.py compare --repo ../.. --workspace fastgate --project fastgate --days 7 --rules old scratch roll --json
```

This reads local `git log` only. Use a repo root, a relative Cargo workspace
and a local `--rev` (default HEAD). The window ends on the tip's UTC date
or `--end YYYY-MM-DD`. The busiest Rust author stands for one machine.
Set `--author` to an exact email to choose another. Only reachable commits
count. A linear commit can hide a squash or fast-forward. The main-line
count shows how many edits could hide one, with no bound on erased branches.

Changes to Rust files and manifests reach local dependents at that commit.
Workspace settings and the lockfile reach every member. Target-specific
edges are included without evaluating features. Build scripts, other input
files and edits that never reach Git can change what actually compiles.
The reader follows first parents, assigns overlapping lines to separate
trees and reuses slots. It spreads builds over at most the preceding hour.
Days start empty. Claims settle in timestamp order, without modeling duration.

**Build counts failed validation.** The median over three recorded days was
9.34 commands with build time per Rust edit. On two other days this overshot
by 33.5%. Hourly absolute errors were 68.2% for builds and 16.6% for active
trees. Use `--rate` for a local estimate. Output includes half and double.
Cross-tree counts require matching tracked package and dependency inputs on
the same day. Interpolated builds have unknown inputs.

Select `--project fastgate` or `--project ruff` for measured package sizes.
Shared compiler names split their seed by incremental writes. Missing sizes
and other repos use a rough 12, 8, 1 and 1 KiB per Rust line for seed,
incremental, linked and other output at the selected revision. These are also
the column order in `data/packages.json` (bytes). Unknown projects borrow
fastgate's process peaks. A package without either size source stops the run.

## Can a rule do better?

For an ordered day of `(tree, Edit)` pairs, `history.ceiling.minimum` looks
ahead and drops the idle worktree or package needed farthest in the future.
It checks that the result reaches a lower bound on writes. If it misses,
it raises an error. This bound assumes free drops and serial placement.
Use `history.ceiling.lookahead` with a positive `drop_price` to evaluate the
same decisions with paid returns. Those decisions can be suboptimal.

## Which outputs can stay in RAM?

```sh
python3 -I emulator.py outputs --trees 4 --budget 32
python3 -I emulator.py outputs --trees 6 --budget 16 --seed 1729 --restart --evict --json
```

This separate experiment projects **additional time from missing outputs**
using single Ruff measurements. It cannot predict total duration. A 128 GiB
host has 8, 16 or 32 GiB for builds. Each tree starts with a full setup.
One quarter of the following edits are wide. New generations, old versions
still in use and outstanding reservations all count against the budget.
When space runs out, new writes go to disk. With `--evict`, the least
recently used idle trees can make room in the experimental steps. The stock
comparison still falls back to disk. A restart clears RAM once at the
idle gap nearest the middle of the sequence.

- `stock` puts setup on disk and admits warm incremental sessions to RAM.
- `programs` keeps passing test programs in RAM until replacement. A failed
  run's program stays on disk. The model assumes the outcome is known.
- `first` tries to place the first incremental state directly in RAM.
- `remove` discards an older disk seed once RAM holds the newer state.
  This frees space. It gives no credit for bytes already written.
- `both` combines programs and first. `all` also removes old seeds.

A miss always rebuilds. Missing programs cost an estimated 14.55 seconds
on a leaf edit and 6.407 on a wide edit for the whole set. Scale by the
lost share of program bytes. Losing all needed incremental state adds
75.906 seconds on a wide edit. The single leaf sample showed no penalty.
Scale by missing session size and add the two penalties if both occur.
The JSON reports estimated program core-seconds and a 16-core upper bound
for missing incremental state. Original records lack CPU times for the latter.
A surviving older seed counts as warm. The experiment assumes no extra disk
copy on an ordinary successful RAM write. Miss costs and failure handling
are scenarios. No output here authorizes dropping a real file.

## Keep the whole build folder in RAM

For an interval trace, call `retention.whole.whole_day(builds, profile, budget)`.
Pass a day's `Build` records in start order, with compilation end, test end
and separate build and test writes in decimal GB. The budget is in GiB.
`Profile` supplies the folder size, daily disk seed writes and assumed seconds
to prepare the seed, restore a folder, rebuild stale inputs and remove a folder.

Each active run pins a full folder through testing. Allow all its new build
bytes during compilation too, or set `growth` to the fraction held at once.
Drop the oldest idle folder without saving. A build that cannot fit even
then writes its changes to disk. Test writes always count. Assume one usable
seed per day and no extra disk copy on a spill. A restart loses idle folders
at the middle gap. Set `restart=False` to omit it, or `clear=False` to keep
idle folders past their last use. The default knows each tree's final use.
Reported seconds sum the supplied costs without shifting the recorded times.
