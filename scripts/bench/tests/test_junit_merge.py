"""Every input to the report collector must be present and complete."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from xml.etree import ElementTree as ET

MERGE = Path(__file__).resolve().parents[1] / "junit-merge.py"
ONE = '<testsuite tests="1"><testcase name="example"/></testsuite>'


class Merge(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.out = self.root / "out.xml"
        (self.root / "first.xml").write_text(ONE)

    def merge(self, *inputs):
        return subprocess.run([sys.executable, "-I", MERGE, self.out, *inputs], cwd=self.root, capture_output=True)

    def test_no_missing_or_invalid_second_input(self):
        for contents in (None, "<broken", "<other/>", "<testsuite/>", ONE.replace('"1"', '"2"')):
            with self.subTest(contents=contents):
                if contents:
                    (self.root / "second.xml").write_text(contents)
                self.assertNotEqual(self.merge("first.xml", "second.xml").returncode, 0)
                self.assertFalse(self.out.exists())

    def test_explicit_empty_outer_suite_is_valid_beside_real_cases_only(self):
        outer = self.root / "outer.xml"
        outer.write_text('<testsuite tests="0" failures="0" errors="0" skipped="0"/>')
        self.assertNotEqual(self.merge("outer.xml").returncode, 0)
        self.assertFalse(self.out.exists())
        self.assertEqual(self.merge("outer.xml", "first.xml").returncode, 0)
        self.assertEqual(len(ET.parse(self.out).findall(".//testcase")), 1)

    def test_overlapping_patterns_do_not_duplicate_cases(self):
        self.assertNotEqual(self.merge("first.xml", "first*.xml").returncode, 0)

    def test_retry_evidence_is_preserved_and_never_inferred(self):
        case = '<testcase name="known"><properties><property name="fastgate.retries" value="1"/></properties></testcase>'
        other = f"<testsuites><testsuite><testsuite>{case}</testsuite></testsuite></testsuites>"
        (self.root / "second.xml").write_text(other)
        self.assertEqual(self.merge("*.xml").returncode, 0)
        report = ET.parse(self.out)
        self.assertEqual([c.get("name") for c in report.iter("testcase")], ["example", "known"])
        self.assertEqual([p.get("value") for p in report.iter("property")], ["1"])


if __name__ == "__main__":
    unittest.main()
