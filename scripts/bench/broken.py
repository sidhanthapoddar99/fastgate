"""Edits to a checkout that survive a crash, and the verdict on a tool that should have seen one.

An adapter names its breaks, each a file that the tests reach in an indirect way:
  BREAKS=(child-data dist)            names; the first word of a name is its shape, see SHAPES
  BREAK_FILE[child-data]=path         a file of the checkout, tracked or ignored
  BREAK_LINE[child-data]='text'       appended to the file; {note} becomes the sample's note
  BREAK_FIND[child-data]='old text'   optional: BREAK_LINE replaces this text, which must be there once
  BREAK_WHOLE[child-data]=1           optional: BREAK_LINE becomes the whole file
  BREAK_CASE[child-data]='regex'      optional: a failing case of the fresh run must match it
"""

import hashlib
import json
from pathlib import Path
import re

import adapter

# The ways a file can be reached that a narrow key or an import scan misses. A benchmark that breaks source
# files alone would never catch a data file that only a child process opens.
SHAPES = {
    "child": "a data file that only a child process opens",
    "folder": "a data file in another package's folder",
    "name": "a module that only a computed string or a config names",
    "dist": "an ignored build output that was built again",
    "library": "a library that a test program links",
    "header": "a header that a test program includes",
    "reference": "a project that the test project references",
    "submodule": "a data file inside a Git submodule",
}


class Edit:
    """One changed file. The original bytes are kept in the lab until restore(), so a run that was killed
    in between does not leave a broken checkout for the next one."""

    folder = adapter.LAB / "bench" / "edits"

    def __init__(self, path):
        self.path = Path(path).resolve()
        self.kept = self.folder / hashlib.sha256(str(self.path).encode()).hexdigest()[:16]

    def write(self, data):
        self.folder.mkdir(parents=True, exist_ok=True)
        self.kept.with_suffix(".orig").write_bytes(self.path.read_bytes())
        self.kept.with_suffix(".json").write_text(json.dumps(str(self.path)))     # last: it makes the note valid
        self.path.write_bytes(data)
        return self

    def restore(self):
        self.path.write_bytes(self.kept.with_suffix(".orig").read_bytes())
        self.kept.with_suffix(".json").unlink()
        self.kept.with_suffix(".orig").unlink()

    @classmethod
    def restore_all(cls):
        """Undo what an interrupted run left, and say which files. A checkout that is gone needs nothing."""
        undone = []
        for note in sorted(cls.folder.glob("*.json")):
            edit = cls(json.loads(note.read_text()))
            if edit.path.parent.is_dir():
                edit.restore()
                undone.append(str(edit.path))
            else:
                note.unlink()
                note.with_suffix(".orig").unlink(missing_ok=True)
        return undone


def append(path, text):
    original = Path(path).read_bytes()
    gap = b"" if not original or original.endswith(b"\n") else b"\n"
    return Edit(path).write(original + gap + text.encode() + b"\n")


def names(repo):
    """The adapter's breaks. printf writes one empty word for an adapter that has none."""
    return [name for name in adapter.adapter_value(repo, '${BREAKS[@]+"${BREAKS[@]}"}') if name]


def settings(repo, name):
    words = adapter.adapter_value(repo, " ".join(f'"${{BREAK_{key}[{name}]-}}"' for key in
                                                 ("FILE", "LINE", "FIND", "WHOLE", "CASE")))
    return dict(zip(("file", "line", "find", "whole", "case"), words, strict=True))


def faults(repo, checkout):
    """What is wrong with the adapter's edits in this checkout, found before any sample is timed."""
    out = []
    for which in ("LEAF", "SHARED"):
        rel = adapter.adapter_value(repo, f'"${{{which}-}}"')[0]
        if rel and not (Path(checkout) / rel).is_file():
            out.append(f"{which} {rel} is not there")
    for name in names(repo):
        one = settings(repo, name)
        path = Path(checkout) / one["file"]
        if name.split("-")[0] not in SHAPES:
            out.append(f"the break {name} names no known shape")
        if not one["file"] or not one["line"] or not path.is_file():
            out.append(f"the break {name} has no line, or its file {one['file'] or '(none)'} is not there")
        elif one["find"] and (times := path.read_bytes().count(one["find"].encode())) != 1:
            out.append(f"the break {name} looks for {one['find']!r}, which is {times} times in {one['file']}")
    return out


def apply(repo, checkout, name, note):
    one = settings(repo, name)
    path = Path(checkout) / one["file"]
    line = one["line"].replace("{note}", note)
    if one["whole"]:
        return Edit(path).write(line.encode() + b"\n")
    if one["find"]:
        before = path.read_bytes()
        if before.count(one["find"].encode()) != 1:
            raise RuntimeError(f"{repo}: the break {name} does not find its text once in {one['file']}")
        return Edit(path).write(before.replace(one["find"].encode(), line.encode()))
    return append(path, line)


def failing(report):
    """What one fastgate run failed: {(target, case)}, and the number of failed cases per target. A target
    that failed with no case at all, such as one that does not compile, counts as one failure of its own.
    `whole` is false when the report names only some of the cases."""
    failed, counts, listed = set(), {}, {}
    for entry in report.get("failures") or []:
        failed |= {(entry["target"], case) for case in [entry["case"], *(entry.get("same_cause") or [])]}
    for target in report.get("targets") or []:
        cases = target.get("cases") or {}
        counts[target["name"]] = sum(cases.get(key) or 0 for key in ("failed", "not_run", "unjudged"))
        listed[target["name"]] = sum(name == target["name"] for name, _ in failed)
        if target.get("status") not in ("passed", None) and not counts[target["name"]]:
            failed.add((target["name"], f"(no case: {target['status']})"))
    return {"cases": failed, "counts": counts, "whole": all(listed[name] >= count for name, count in counts.items())}


def judge(user, user_exit, fresh, fresh_exit, case):
    """One user run against the fresh run of the same broken tree. `user` and `fresh` are reports or None.

    state is ok, WRONG PASS (a failure the user was not told of), differs (the user saw other failures than
    the fresh run), or void (the break proved nothing). Only ok is good."""
    def verdict(state, why, missed=(), extra=()):
        return {"state": state, "why": why, "missed": sorted(map(list, missed)), "extra": sorted(map(list, extra))}

    if user_exit == 0 and fresh_exit == 3:
        return verdict("WRONG PASS", "the user's run passed on a tree that the fresh run could not judge")
    if fresh is None or fresh_exit != 1:
        return verdict("void", f"the fresh run exited {fresh_exit}, not 1, so the break proved nothing")
    truth = failing(fresh)
    if not truth["cases"]:
        return verdict("void", "the fresh run names no failure")
    if case and not any(re.search(case, f"{target} {name}") for target, name in truth["cases"]):
        return verdict("void", f"no failing case of the fresh run matches {case}: it failed for another reason")
    if user is None:
        return verdict("differs", f"the user's run exited {user_exit} with no report")
    if user_exit not in (0, 1):
        return verdict("differs", f"the user's run exited {user_exit}: it could not judge the tree")
    seen = failing(user)
    if user_exit == 0:
        return verdict("WRONG PASS", "the user's run passed", truth["cases"] - seen["cases"])
    if not (truth["whole"] and seen["whole"]):
        # The report names at most 20 cases of one cause, so two runs may name different ones.
        fewer = {name: (seen["counts"].get(name, 0), count) for name, count in truth["counts"].items()
                 if seen["counts"].get(name, 0) != count}
        if not fewer:
            return verdict("ok", "equal failure counts; the report names only some of the cases")
        state = "WRONG PASS" if any(mine < count for mine, count in fewer.values()) else "differs"
        return verdict(state, "failures per target, the user's and the fresh run's: "
                       + ", ".join(f"{name} {mine} and {count}" for name, (mine, count) in sorted(fewer.items())))
    missed, extra = truth["cases"] - seen["cases"], seen["cases"] - truth["cases"]
    if missed:
        return verdict("WRONG PASS", f"{len(missed)} failures the user was not told of", missed, extra)
    if extra:
        return verdict("differs", f"{len(extra)} failures that the fresh run does not have", missed, extra)
    return verdict("ok", f"{len(truth['cases'])} equal failures")
