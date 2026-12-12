#!/usr/bin/env python3
"""Merge many JUnit XML files into one <testsuites> report, with fastgate's retry count.

Usage: junit-merge.py OUT GLOB [GLOB ...]
Gradle writes one report per test class, and CTest writes one file; fastgate's command runner reads
one report per launch. Files that are not JUnit XML are skipped. Exits 0 even when no file matched,
so the caller's own exit code stays the verdict; fastgate then sees an empty report and refuses to
call it a pass.

fastgate reuses a target's pass only when every passing case proves it needed no retry, through a
`fastgate.retries` property of 0. Neither Gradle nor CTest writes one, and the benchmark runs
neither with a retry option, so a passing case gets `fastgate.retries = 0` unless the report shows
a retry: a flaky or rerun element, or the same case twice. Such a case gets no property, so fastgate
does not reuse that target's pass.
"""
import collections
import glob
import sys
import xml.etree.ElementTree as ET

RETRIED = {"flakyFailure", "flakyError", "rerunFailure", "rerunError"}
NOT_PASSED = {"failure", "error", "skipped"}

out, patterns = sys.argv[1], sys.argv[2:]
root = ET.Element("testsuites")
for pattern in patterns:
    for path in sorted(glob.glob(pattern, recursive=True)):
        try:
            tree = ET.parse(path).getroot()
        except ET.ParseError:
            continue
        suites = [tree] if tree.tag == "testsuite" else list(tree.iter("testsuite"))
        root.extend(suites)

cases = list(root.iter("testcase"))
seen = collections.Counter((case.get("classname"), case.get("name")) for case in cases)
for case in cases:
    children = {child.tag for child in case}
    if children & (NOT_PASSED | RETRIED) or seen[(case.get("classname"), case.get("name"))] > 1:
        continue
    properties = case.find("properties")
    if properties is None:
        properties = ET.Element("properties")
        case.insert(0, properties)
    if any(p.get("name", "").startswith("fastgate.") for p in properties):
        continue
    ET.SubElement(properties, "property", name="fastgate.retries", value="0")
ET.ElementTree(root).write(out, encoding="utf-8", xml_declaration=True)
