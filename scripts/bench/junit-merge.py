#!/usr/bin/env python3
"""Combine complete JUnit reports without changing their retry evidence.

Usage: junit-merge.py OUT GLOB [GLOB ...]
Every pattern must match and every matched file must be a complete report.
"""
import glob
from pathlib import Path
import sys
import tempfile
import xml.etree.ElementTree as ET


def suites(path):
    root = ET.parse(path).getroot()
    if root.tag not in {"testsuite", "testsuites"}:
        raise ValueError(f"{path} is not a JUnit report")
    result = [root] if root.tag == "testsuite" else root.findall("testsuite")
    if not result:
        raise ValueError(f"{path} has no test suites")
    if root.tag == "testsuites" and any(child.tag != "testsuite" for child in root):
        raise ValueError(f"{path} has unexpected content outside its suites")
    for suite in root.iter():
        if suite.tag not in {"testsuite", "testsuites"}:
            continue
        cases = list(suite.iter("testcase"))
        if not cases and suite.tag == "testsuite" and "tests" not in suite.attrib:
            raise ValueError(f"{path} has no test cases or explicit zero count")
        counts = {"tests": len(cases)}
        for tag, attr in (("failure", "failures"), ("error", "errors"), ("skipped", "skipped")):
            counts[attr] = sum(c.find(tag) is not None for c in cases)
        for key, count in counts.items():
            if key in suite.attrib and int(suite.attrib[key]) != count:
                raise ValueError(f"{path} reports {suite.attrib[key]} {key}, found {count}")
    return result


def merge(out, patterns):
    combined = ET.Element("testsuites")
    seen = set()
    for pattern in patterns:
        matches = sorted(glob.glob(pattern, recursive=True))
        if not matches:
            raise ValueError(f"no reports match {pattern}")
        for name in matches:
            path = Path(name).resolve(strict=True)
            if path == out.resolve() or path in seen:
                raise ValueError(f"duplicate report or output in inputs: {path}")
            seen.add(path)
            combined.extend(suites(path))
    if combined.find(".//testcase") is None:
        raise ValueError("no test cases across the reports")
    with tempfile.NamedTemporaryFile(dir=out.parent, delete=False) as result:
        ET.ElementTree(combined).write(result, encoding="utf-8", xml_declaration=True)
    Path(result.name).replace(out)


if __name__ == "__main__":
    try:
        merge(Path(sys.argv[1]), sys.argv[2:])
    except (ValueError, OSError, ET.ParseError, IndexError) as error:
        sys.exit(f"junit-merge: {error}")
