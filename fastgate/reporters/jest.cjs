// Reports each Jest case to fastgate when its file ends. For Jest 29 and 30.
const { openSync, writeSync } = require("node:fs");
const { relative, sep } = require("node:path");

const MESSAGE = 8 << 10;
const OUTPUT = 64 << 10;

module.exports = class FastgateReporter {
  lines = 0;
  files = 0;

  constructor(config) {
    this.fd = openSync(process.env.FASTGATE_EVENTS, "a");
    this.root = process.env.FASTGATE_ROOT;
    // Tests run in this process or in children, and see neither name.
    delete process.env.FASTGATE_EVENTS;
    delete process.env.FASTGATE_ROOT;
    this.put("start", { v: 1, tool: "jest", version: version(), root: this.root });
    this.opened = globalThis[Symbol.for("fastgate.opened")];
    this.opened?.safely(() => this.opened.hook.begin(this.opened, config));
  }

  // Says what runs, so a test that hangs has a name. Jest runs a few files in its own process, and a
  // crash there ends this reporter too, so `own` tells those. A worker's crash is the result of its
  // file.
  onTestFileStart(test) {
    this.now(test);
  }

  onTestCaseStart(test, { ancestorTitles, title }) {
    this.now(test, [...ancestorTitles, title].join(" > "));
  }

  now(test, name) {
    const own = process.env.JEST_WORKER_ID !== undefined;
    const file = relative(this.root, test.path).replaceAll(sep, "/");
    this.put("now", { file, project: test.context.config.displayName?.name, name, own });
  }

  onTestFileResult(test, result) {
    const file = relative(this.root, test.path).replaceAll(sep, "/");
    const project = test.context.config.displayName?.name;
    const log = (result.console ?? []).map(({ type, message }) => `${type}: ${message}`).join("\n");
    const seen = new Map();
    for (const one of result.testResults) {
      const full = [...one.ancestorTitles, one.title].join(" > ");
      const count = (seen.get(full) ?? 0) + 1;
      seen.set(full, count);
      const name = count === 1 ? full : `${full}#${count}`;
      const outcome = OUTCOMES[one.status] ?? "failed";
      const told = outcome === "failed" ? failure(one.failureMessages.join("\n\n"), log) : {};
      const attempts = Math.max(1, one.invocations ?? 1);
      this.put("case", { file, project, name, outcome, ms: one.duration ?? 0, attempts, ...told });
    }
    // An error of the file itself, such as a failed import or a worker that died.
    const broken = result.testExecError && (result.failureMessage ?? String(result.testExecError.message));
    if (broken) this.put("case", { file, project, outcome: "failed", attempts: 1, ...failure(broken, log) });
    const ms = Math.max(0, (result.perfStats?.end ?? 0) - (result.perfStats?.start ?? 0));
    const own = result.testResults.reduce((sum, one) => sum + (one.duration ?? 0), 0);
    this.put("file", { file, project, ms, setup_ms: Math.max(0, ms - own), finished: !broken });
    this.files++;
  }

  onRunComplete(_, results) {
    const error = results.runExecError;
    if (error) this.put("fault", { message: String(error.stack ?? error.message) });
    this.opened?.finish();
    const left = Math.max(results.numTotalTestSuites - this.files, results.wasInterrupted ? 1 : 0);
    this.put("end", { lines: this.lines, left });
  }

  put(t, fields) {
    const line = Buffer.from(`${JSON.stringify({ t, ...fields }, clean)}\n`);
    if (writeSync(this.fd, line) !== line.length) throw new Error("fastgate's event file took only a part of a line");
    this.lines++;
  }
};

const OUTCOMES = { passed: "passed", pending: "skipped", skipped: "skipped", disabled: "skipped", todo: "skipped" };

function version() {
  try {
    return require(require.resolve("jest/package.json", { paths: [process.cwd()] })).version;
  } catch {
    return "unknown";
  }
}

function failure(text, log) {
  const output = text + (log && `\n--- console ---\n${log}`);
  return { message: text.slice(0, MESSAGE), output: output.slice(0, OUTPUT), dropped: Math.max(0, output.length - OUTPUT) };
}

// Rust's strings cannot hold half of a surrogate pair, so it is written out.
function clean(_, value) {
  if (typeof value !== "string") return value;
  const half = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g;
  return value.replace(half, (unit) => `\\u${unit.charCodeAt(0).toString(16)}`);
}
