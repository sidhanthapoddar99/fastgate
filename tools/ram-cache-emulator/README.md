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
newest idle owner first. A discard costs zero. A save charges the full
copy. Write GB includes saves, linked programs, other output and incremental
writes. A RAM hit means at least one active name landed in RAM. Peak counts
sessions before retirement, held is the final amount and claim includes
pending reservations. These exclude process memory.

**Limits.** A difference up to 10% is a tie. This cannot predict elapsed
time or establish that sharing a build is safe. Validate a promising rule
with a real build, including the next return after discarding a session.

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
