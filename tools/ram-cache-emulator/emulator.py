"""Estimate disk writes and cache use without running a compiler."""
import argparse
import json
import sys
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from days import KINDS, PEAK, day
from history import scenario
from measured import cases, check
from rules import RULES
from retention import command


def score(as_json):
    rows = list(check(cases()))
    passed = sum(r["ok"] for r in rows)
    if as_json:
        print(json.dumps(rows))
    else:
        print(f"{'case':<20} {'arm':<12} {'measured GB':>12} {'model GB':>12}  order  result")
        for r in rows:
            print(f"{r['case']:<20} {r['arm']:<12} {r['measured']:12.6f} {r['gb']:12.6f}  "
                  f"{r['order']:<6} {'pass' if r['ok'] else 'FAIL'}")
        print(f"{passed}/{len(rows)} totals passed, {sum(r['order'] == 'pass' for r in rows)} clear orders passed")
    return int(not rows or passed != len(rows))


def compare(args):
    if args.repo:
        return scenario.show(args)
    args.project = args.project or "fastgate"
    rows = [day(rule, args.project, args.cap, args.trees, args.kind,
                args.parallel, args.edits, args.stress, args.seed, args.drop_price) for rule in args.rules]
    if args.json:
        print(json.dumps(rows))
        return
    print(f"{args.project}, {args.cap} GiB, {args.trees} trees, {args.edits} {rows[0]['kind']} edits, "
          f"{args.parallel} writer(s), seed {args.seed}, drop price {args.drop_price:g}. "
          "Warm disk seeds, empty RAM, one quarter for cache.")
    print(f"{'rule':<16} {'write GB':>11} {'save GB':>10} {'drop GB':>10} {'rebuild GB':>11} {'RAM hits':>9} "
          f"{'peak GiB':>10} {'held GiB':>10} {'claim GiB':>10}")
    for r in rows:
        print(f"{r['rule']:<16} {r['gb']:11.5f} {r['save']:10.5f} {r['discard']:10.5f} "
              f"{r['rebuild']:11.5f} {r['ram']:9} {r['peak']:10.3f} {r['held']:10.3f} {r['reserved']:10.3f}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    verify = commands.add_parser("check", help="check measured totals and clear differences")
    run = commands.add_parser("compare", help="run the same day under several rules")
    for sub in (verify, run):
        sub.add_argument("--json", action="store_true")
    run.add_argument("--rules", choices=RULES, nargs="+", default=list(RULES))
    run.add_argument("--project", choices=PEAK)
    run.add_argument("--cap", type=int, choices=(32, 64, 128), default=64, help="host GiB")
    run.add_argument("--trees", type=int, default=4)
    run.add_argument("--kind", choices=KINDS, default="shared")
    run.add_argument("--edits", type=int, default=5)
    run.add_argument("--drop-price", type=float, default=0,
                     help="extra disk writes per GB of stale output on return (default 0)")
    run.add_argument("--seed", type=int, default=913, help="random seed for the day")
    run.add_argument("--parallel", type=int, default=1)
    run.add_argument("--stress", choices=("normal", "held", "change"), help="32 GiB host pressure")
    scenario.arguments(run)
    command.arguments(commands)
    args = parser.parse_args(argv)
    if args.command == "check":
        return score(args.json)
    try:
        if args.command == "outputs":
            command.show(args)
        else:
            compare(args)
    except ValueError as error:
        parser.error(str(error))
    return 0


if __name__ == "__main__":
    sys.exit(main())
