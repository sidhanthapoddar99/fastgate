#!/usr/bin/env python3
"""Sum one shadow evening per cell: the seconds Rust pass reuse would have saved, the
disagreements, and how often a rebuilt test executable came out byte-identical.

Usage: python3 -I shadow-summary.py <results folder> [tool]   (tool defaults to fastgate-shadow)
Reads every report fastgate printed with --json in results/<repo>/<scenario>/<tool>/NN/stdout.log
and, for four-worktrees, NN.lanes-<k>.log. Each target row's `shadow` record comes from
`fastgate run --cache-shadow`. Prints one JSON object per cell:
  samples, targets (rows with a shadow record), missing_shadow (target rows without one: the run
  could not open its results store, so the cell is incomplete), would_reuse, eligible_s (sum of
  eligible_ms over the would-reuse targets whose fresh run agreed; a disagreed one would have been
  a false pass, not a saving), unproved_s (the same sum over disagreed and unchecked targets),
  eligible_s_per_sample, wall_s (sum of every shadow row's wall), agreed / disagreed / unchecked,
  and binaries: a count per last_pass value plus
  identical_rate = identical / (identical + different), the share of rebuilt executables whose
  bytes matched the last passing build of the same file; null when nothing was rebuilt.
fastgate's eligible_ms already leaves out a group build that also built a target that would not
reuse, because a reuse run still pays that build.
A cell with any disagreement also lists each one (sample, target, why), because each is a key
defect or a flaky test to explain.
"""
import json
import sys
from collections import Counter
from pathlib import Path


def reports(text):
    """Every JSON report fastgate printed with --json, in order (as runner.py reads them)."""
    decoder, found, at = json.JSONDecoder(), [], 0
    while (at := text.find('{\n  "schema_version"', at)) >= 0:
        try:
            report, end = decoder.raw_decode(text, at)
        except ValueError:
            at += 1
            continue
        found.append(report)
        at = end
    return found


def sample_rows(sample):
    logs = [sample / "stdout.log", *sorted(sample.parent.glob(f"{sample.name}.lanes-*.log"))]
    text = "".join(log.read_text(errors="replace") for log in logs if log.exists())
    for report in reports(text):
        for row in report.get("targets") or []:
            yield row


def cell(folder):
    samples = sorted(p for p in folder.iterdir() if p.is_dir() and p.name.isdigit())
    out = {"samples": len(samples), "targets": 0, "missing_shadow": 0, "would_reuse": 0,
           "eligible_s": 0.0, "unproved_s": 0.0, "wall_s": 0.0, "agreed": 0, "disagreed": 0,
           "unchecked": 0}
    binaries, disagreements = Counter(), []
    for sample in samples:
        for row in sample_rows(sample):
            shadow = row.get("shadow")
            if not isinstance(shadow, dict):
                out["missing_shadow"] += 1
                continue
            out["targets"] += 1
            out["wall_s"] += (row.get("wall_ms") or 0) / 1000
            if shadow.get("would_reuse"):
                out["would_reuse"] += 1
                agreement = shadow.get("agreement", "unchecked")
                out[agreement] = out.get(agreement, 0) + 1
                saved = "eligible_s" if agreement == "agreed" else "unproved_s"
                out[saved] += shadow.get("eligible_ms", 0) / 1000
                if agreement == "disagreed":
                    disagreements.append({"sample": sample.name, "target": row.get("name"),
                                          "why": shadow.get("why")})
            for binary in shadow.get("binaries") or []:
                binaries[binary.get("last_pass", "unknown")] += 1
    rebuilt = binaries["identical"] + binaries["different"]
    out["eligible_s"] = round(out["eligible_s"], 1)
    out["unproved_s"] = round(out["unproved_s"], 1)
    out["wall_s"] = round(out["wall_s"], 1)
    out["eligible_s_per_sample"] = round(out["eligible_s"] / len(samples), 1) if samples else None
    out["binaries"] = dict(binaries, identical_rate=round(binaries["identical"] / rebuilt, 3) if rebuilt else None)
    if disagreements:
        out["disagreements"] = disagreements
    return out


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    results = Path(sys.argv[1])
    tool = sys.argv[2] if len(sys.argv) > 2 else "fastgate-shadow"
    for folder in sorted(results.glob(f"*/*/{tool}")):
        if folder.is_dir():
            repo, scenario = folder.parent.parent.name, folder.parent.name
            summary = cell(folder)
            if summary["missing_shadow"]:
                print(f"{repo}/{scenario}: {summary['missing_shadow']} target rows have no shadow "
                      "record", file=sys.stderr)
            print(json.dumps({"repo": repo, "scenario": scenario, **summary}))


if __name__ == "__main__":
    main()
