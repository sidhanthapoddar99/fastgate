import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from history import gitlog
from history.gitlog import Commit
from history.replay import sharing
from history.timeline import Build, Change, allocate, builds, lines, slots
from history.workspace import Workspace


class History(unittest.TestCase):
    def test_raw_names_and_empty_merge(self):
        raw = (b"\0child 40 left right\0one\0\0left 30 base\0one\0"
               b"\n:100644 100644 abc def M\0two\nwords.rs\0"
               b":100644 000000 def 000 D\0gone.rs\0")
        merge, left = gitlog.parse(raw)
        self.assertEqual(merge.files, {})
        self.assertEqual(merge.parents, (b"left", b"right"))
        self.assertEqual(left.files, {"two\nwords.rs": b"def", "gone.rs": None})

    def test_full_context_recovers_manifest_after_edit(self):
        raw = (b"diff --git a/Cargo.toml b/Cargo.toml\nindex abc..def 100644\n"
               b"--- a/Cargo.toml\n+++ b/Cargo.toml\n@@ -1,2 +1,2 @@\n"
               b" [package]\n-name='old'\n+name='new'\n")
        with patch.object(gitlog, "log", return_value=raw):
            text = gitlog.manifest_text(".", {b"def": b"commit"})
            self.assertEqual(text[b"def"], b"[package]\nname='new'")
            with self.assertRaises(ValueError):
                gitlog.manifest_text(".", {b"absent": b"commit"})

    def test_workspace_edges_and_old_manifest(self):
        docs = {
            1: {"workspace": {"members": ["crates/*"], "dependencies": {"lib": {"path": "crates/a"}}}},
            2: {"package": {"name": "a"}},
            3: {"package": {"name": "b"}, "dependencies": {"lib": {"workspace": True}}},
            4: {"package": {"name": "b"}},
            5: {"package": {"name": "c"}, "target": {"cfg(unix)": {
                "build-dependencies": {"alias": {"path": "../b", "package": "b"}}}}},
        }
        state = {".": 1, "crates/a": 2, "crates/b": 3, "crates/c": 5}
        first = Workspace(".", state, docs.__getitem__)
        second = Workspace(".", {**state, "crates/b": 4}, docs.__getitem__)
        self.assertEqual(first.edits(["crates/a/src/lib.rs"]), set(first.names))
        self.assertEqual(second.edits(["crates/a/src/lib.rs"]), {"crates/a"})
        self.assertEqual(second.edits(["Cargo.lock"]), set(second.names))
        self.assertFalse(first.edits(["docs/readme.md"]))

    def test_first_parent_and_reuse_after_overlap(self):
        def node(k, t, *parents):
            return Commit(k, t, parents, b"one", {})
        nodes = [node(4, 50, 2, 3), node(3, 40, 1), node(2, 30, 1), node(1, 20)]
        graph = {c.oid: c for c in nodes}
        lane = lines(graph)
        self.assertEqual(lane[2], lane[1])
        self.assertNotEqual(lane[2], lane[3])
        _, count = allocate(graph, nodes[1:3], 0, lane)
        self.assertEqual(count, 2)
        self.assertEqual(slots({1: (1, 2), 2: (2, 3)}), {1: 1, 2: 1})

    def test_inferred_edits_are_unknown_and_other_tree_required(self):
        first = Change(0, 10, 1, {"a": 42})
        second = Change(5, 15, 2, {"a": 42})
        events = builds([first, second], 2.5)
        self.assertEqual(len(events), 5)
        self.assertEqual(sharing(events), dict(matches=1, known=2, unknown=3))
        self.assertEqual(sharing(builds([first, first], 1))["matches"], 0)
        events.append(Build(16, 3, frozenset(["a"]), {"a": 43}))
        self.assertEqual(sharing(events)["matches"], 1)


if __name__ == "__main__":
    unittest.main()
