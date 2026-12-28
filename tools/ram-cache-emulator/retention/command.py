"""Opt-in output placement experiment, independent of the measured write checks."""
import json

from retention.mixed import ruff
from retention.outputs import replay, STEPS


def arguments(commands):
    p = commands.add_parser("outputs", help="model placement and loss of Ruff build outputs")
    p.add_argument("--trees", type=int, choices=(3, 4, 6), default=4)
    p.add_argument("--budget", type=int, choices=(8, 16, 32), default=32, help="cache GiB on 128 GiB")
    p.add_argument("--seed", type=int, default=913)
    p.add_argument("--restart", action="store_true", help="clear RAM once near the middle")
    p.add_argument("--evict", action="store_true", help="retire idle owners under pressure")
    p.add_argument("--json", action="store_true")


def show(args):
    turns = ruff(args.trees, args.seed)
    results = {}
    for name, steps in STEPS.items():
        row = replay(turns, "ruff", args.budget, steps, args.restart, args.evict and name != "stock")
        results[name] = row
        row["saved_gb"] = results["stock"]["gb"] - row["gb"]
    if args.json:
        print(json.dumps(dict(trees=args.trees, seed=args.seed, budget=args.budget,
                              restart=args.restart, evict=args.evict, rows=results)))
        return
    print(f"Ruff, {args.trees} trees, {args.budget} GiB cache, seed {args.seed}, "
          f"restart {args.restart}, eviction {args.evict}. Setup plus 20 edits per tree.")
    print("Projected miss costs only. Program CPU is estimated. Incremental CPU is unknown.")
    print(f"{'step':<10} {'write GB':>10} {'saved GB':>10} {'lost s':>10} {'peak GiB':>10} "
          f"{'program misses':>16} {'state misses':>14}")
    for name, row in results.items():
        programs = row["restart_program"] + row["pressure_program"]
        notes = row["restart_note"] + row["pressure_note"]
        print(f"{name:<10} {row['gb']:10.2f} {row['saved_gb']:10.2f} {row['seconds']:10.2f} "
              f"{row['peak']:10.2f} {programs:16} {notes:14}")
