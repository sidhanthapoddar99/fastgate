// Run exact fixture IDs and report the cases Bun actually ran to the native gate.
import { dirname, join } from "node:path";

type XmlElement = {
  name: string;
  attributes: Record<string, string>;
  children: (XmlElement | string)[];
};

function elements(node: XmlElement, name: string) {
  return node.children.filter((child): child is XmlElement =>
    typeof child !== "string" && child.name === name);
}

function groupCases(ids: unknown, allowed: Set<string>) {
  if (!Array.isArray(ids) || ids.length === 0) throw new Error("expected smoke case IDs");
  const groups = new Map<string, string[]>();
  for (const id of ids) {
    if (typeof id !== "string") throw new Error("expected a smoke case ID");
    const space = id.indexOf(" ");
    const file = id.slice(0, space);
    const name = id.slice(space + 1);
    if (space < 1 || !name || !allowed.has(file)) {
      throw new Error(`invalid queue fixture smoke case: ${id}`);
    }
    const names = groups.get(file) ?? [];
    names.push(name);
    groups.set(file, names);
  }
  return groups;
}

function reportCases(suite: XmlElement, file: string, ancestors: string[] = []): XmlElement[] {
  if (suite.attributes.file !== file) throw new Error(`Bun reported an unexpected fixture for ${file}`);
  const cases = [];
  for (const row of elements(suite, "testcase")) {
    if (elements(row, "skipped").length) continue;
    if (row.attributes.file !== file || !row.attributes.name) {
      throw new Error(`Bun reported an invalid case for ${file}`);
    }
    row.attributes.classname = file;
    row.attributes.name = [...ancestors, row.attributes.name].join(" ");
    cases.push(row);
  }
  for (const child of elements(suite, "testsuite")) {
    cases.push(...reportCases(child, file, [...ancestors, child.attributes.name]));
  }
  return cases;
}

async function runFile(file: string, names: string[], path: string) {
  const pattern = `^(?:${names.map(name => RegExp.escape(name)).join("|")})$`;
  const runner = Bun.spawn([
    process.execPath, "--no-env-file", "test", "--concurrent",
    `--max-concurrency=${process.env.RUST_TEST_THREADS ?? "1"}`, `./${file}`,
    `--test-name-pattern=${pattern}`, "--reporter=junit", `--reporter-outfile=${path}`,
  ], { stdout: "inherit", stderr: "inherit" });
  const status = await runner.exited;
  const report = Bun.file(path);
  if (!await report.exists()) {
    throw new Error(`Bun did not report these smoke cases: ${names.map(name => `${file} ${name}`).join(", ")}`);
  }
  const junit = Bun.XML.parse(await report.text(), { compact: false }) as XmlElement;
  if (junit.name !== "testsuites") throw new Error(`invalid Bun JUnit report for ${file}`);
  const cases = elements(junit, "testsuite").flatMap(suite => reportCases(suite, file));
  return { status, cases };
}

const [manifest, ...files] = Bun.argv.slice(2);
const report = process.env.FASTGATE_JUNIT;
if (!manifest || !report) throw new Error("the native gate must supply a case list and a JUnit path");
const groups = groupCases(await Bun.file(manifest).json(), new Set(files.map(file => file.slice(2))));
const suite: XmlElement = { name: "testsuite", attributes: { name: "gate-queue" }, children: [] };
for (const [index, [file, names]] of [...groups].entries()) {
  const path = join(dirname(report), `fixture-${index}.xml`);
  const result = await runFile(file, names, path);
  suite.children.push(...result.cases);
  if (result.status !== 0) process.exitCode = 1;
}
await Bun.write(report, Bun.XML.stringify(suite));
