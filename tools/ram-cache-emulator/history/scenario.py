"""Command-line view of the commit scenario, kept separate from recorded runs."""
from collections import defaultdict
from datetime import date, datetime, time, timedelta, timezone
import json
import math
from posixpath import normpath

from history.gitlog import log
from history.replay import compare_days, prices
from history.timeline import builds, trace

# Median daily commands with positive build time per Rust edit on three days.
RATE = 2822 / 302


def arguments(run):
    run.add_argument("--repo", help="local Git repository for a commit scenario")
    run.add_argument("--rev", default="HEAD")
    run.add_argument("--workspace", default=".", help="workspace folder relative to the repo")
    run.add_argument("--author", help="exact Git author email (default busiest Rust author)")
    run.add_argument("--end", type=date.fromisoformat, help="last UTC day (default tip date)")
    run.add_argument("--days", type=int, default=7)
    run.add_argument("--rate", type=float, default=RATE, help="builds per Rust edit")


def scenario(args):
    if args.days < 1 or args.rate <= 0 or not math.isfinite(args.rate):
        raise ValueError("days and rate must be positive")
    if args.rev.startswith("-"):
        raise ValueError("use a local revision")
    end = args.end
    if not end:
        stamp = log(args.repo, "-1", "--no-patch", "--format=%ct", args.rev, "--")
        if not stamp.strip().isdigit():
            raise ValueError("no local commit timestamp for this revision")
        end = datetime.fromtimestamp(int(stamp), timezone.utc).date()
    stop = int(datetime.combine(end + timedelta(days=1), time(), timezone.utc).timestamp())
    changes, info, paths = trace(args.repo, args.rev, normpath(args.workspace),
                                 stop - args.days * 86400, stop, args.author)
    used = {name for c in changes for name in c.versions}
    profile = args.project or "lines"
    values, guessed = prices(args.repo, args.rev, paths, profile, used)
    output = dict(source="commit scenario", validated=False, end=str(end), days=args.days, cap=args.cap,
                  assumptions="One author, warm disk, daily RAM reset, serial claims. Build rate failed validation.",
                  drop_price=args.drop_price, profile=profile, guessed=guessed, packages=len(values), **info, rates=[])
    for factor in (.5, 1, 2):
        days = defaultdict(list)
        rate = args.rate * factor
        for build in builds(changes, rate):
            days[int(build.time // 86400)].append(build)
        comparison = compare_days(days, values, profile, args.cap, args.rules, args.drop_price)
        output["rates"].append(dict(rate=rate, **comparison))
    return output


def show(args):
    data = scenario(args)
    if args.json:
        print(json.dumps(data))
        return
    print(f"Commit scenario, {data['days']} UTC days through {data['end']}, {data['cap']} GiB. "
          f"One author, {data['commits']} Rust edits, {data['other_authors']} others excluded.")
    print(f"Lines of work {data['lines']}, inferred trees {data['trees']}. "
          f"{data['linear']} main-line edits may hide squashes or fast-forwards.")
    print(f"{data['profile']} prices, {data['guessed']}/{data['packages']} packages guessed from lines. "
          f"Drop price {args.drop_price:g}. "
          "Hourly build counts failed validation. Warm seeds, empty RAM each day.")
    for run in data["rates"]:
        print(f"\n{run['rate']:.3f} builds/edit, {run['builds']} builds on {run['days']} active days. "
              f"Same-day cross-tree matches {run.get('matches', 0)}/{run.get('known', 0)} known, "
              f"{run.get('unknown', 0)} unknown.")
        print(f"{'rule':<17} {'write GB':>12} {'rebuild GB':>12} {'peak GiB':>10} {'wins 20%':>10} {'losses 5%':>10}")
        for r in run["rows"]:
            print(f"{r['rule']:<17} {r['gb']:12.4f} {r['rebuild']:12.4f} {r['peak']:10.3f} {r['wins']:10} {r['losses']:10}")
