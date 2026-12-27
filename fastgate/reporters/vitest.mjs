// Reports each Vitest case to fastgate as it ends. For Vitest 3 and newer.
import { existsSync, openSync, readFileSync, realpathSync, writeSync } from "node:fs";
import { createRequire } from "node:module";
import { join, relative, resolve, sep } from "node:path";

const MESSAGE = 8 << 10;
const OUTPUT = 64 << 10;
// The parts of a file's time before its tests, as Vitest names them.
const SETUP = [
  ["environmentSetupDuration", "the test environment"],
  ["prepareDuration", "the start of Vitest's test runner"],
  ["collectDuration", "the imports of the test files"],
  ["setupDuration", "the setup files"],
];

export default class FastgateReporter {
  #events = process.env.FASTGATE_EVENTS;
  #root = process.env.FASTGATE_ROOT;
  #lines = 0;
  #left = 0;
  #names = new Map();
  #logs = new Map();
  #ended = new Set();
  #files = new Map();
  #open = new Map();
  #visited = new Set();
  #setup = new Map();
  #exact;

  onInit(vitest) {
    // Tests run in child processes and threads, which copy the environment later.
    delete process.env.FASTGATE_EVENTS;
    delete process.env.FASTGATE_ROOT;
    this.vitest = vitest;
    // A missing snapshot fails, and none is written. The workers read this setting when they start.
    vitest.config.snapshotOptions.updateSnapshot = "none";
    nearFirstFiles(vitest, this.#root);
    this.#exact = exactFiles(vitest);
    this.fd = openSync(this.#events, "a");
    this.#put("start", { v: 1, tool: "vitest", version: vitest.version, root: this.#root });
    this.opened = globalThis[Symbol.for("fastgate.opened")];
    this.opened?.safely(() => this.opened.hook.begin(this.opened, vitest));
    // Before Vitest's own listener, which ends the process. Without that one Node ends it itself.
    if (process.listenerCount("unhandledRejection")) process.prependListener("unhandledRejection", this.#stops);
  }

  // A test process of Vitest 3 that dies while Vitest sends it something ends Vitest at once, with no
  // word to a reporter and none about the file. So each file that a process had is told as failed.
  #stops = (error) => {
    if (error?.code !== "ERR_IPC_CHANNEL_CLOSED") return;
    process.off("unhandledRejection", this.#stops);
    this.#broken();
    const others = this.#files.size - this.#open.size;
    const rest = others ? `, so ${others} more test files did not run` : "";
    this.#put("fault", { message: `a test process crashed and Vitest stopped${rest}: ${error.message}` });
    const which = this.#open.size === 1 ? "" : ", in this file or in another one that had not ended";
    this.#unended([...this.#open.keys()], `a test process crashed${which}`);
    this.#put("end", { lines: this.#lines, left: others });
  };

  onTestRunStart(files) {
    const chosen = this.#exact ? files.filter(this.#exact) : files;
    this.began = Date.now();
    this.#left = chosen.length;
    for (const file of chosen) this.#files.set(fileKey(file), this.#place(file));
  }

  onTestModuleQueued(module) {
    this.#open.set(fileKey(module), module);
  }

  onTestModuleCollected(module) {
    this.onTestModuleQueued(module);
  }

  onUserConsoleLog({ taskId, content }) {
    const before = this.#logs.get(taskId) ?? "";
    if (before.length <= OUTPUT) this.#logs.set(taskId, before + content);
  }

  onTestCaseReady(test) {
    // Vitest can tell a case's start after its end, and nothing would end that start.
    if (!this.#ended.has(test)) this.#put("begin", this.#key(test));
  }

  onTestCaseResult(test) {
    const { state, errors, note } = test.result();
    if (state === "pending") return false;
    if (this.#ended.has(test)) return true;
    this.#ended.add(test);
    const ms = test.diagnostic()?.duration ?? 0;
    const told = state === "failed" ? failure(errors, this.#logs.get(test.id)) : { message: note };
    this.#logs.delete(test.id);
    this.#put("case", { ...this.#key(test), outcome: state, ms, attempts: attempts(test), ...told });
    return true;
  }

  onTestModuleEnd(module) {
    const { file, project } = this.#place(module);
    this.#files.delete(fileKey(module));
    this.#open.delete(fileKey(module));
    const tests = [...module.children.allTests()];
    // A cancelled or skipped case can end without an event of its own.
    const left = tests.filter((test) => !this.onTestCaseResult(test)).length;
    // An error of a file or of a hook around a suite belongs to no case.
    const errors = [module, ...module.children.allSuites()].flatMap((part) => part.errors());
    if (errors.length) this.#put("case", { file, project, outcome: "failed", attempts: 1, ...failure(errors) });
    const times = module.diagnostic();
    const ms = Object.entries(times).reduce((sum, [key, n]) => (/duration$/i.test(key) ? sum + n : sum), 0);
    const own = tests.reduce((sum, test) => sum + (test.diagnostic()?.duration ?? 0), 0);
    for (const [key, name] of SETUP) this.#costs(name, times[key]);
    this.#costs("the hooks of the test files", (times.duration ?? 0) - own);
    this.#put("file", { file, project, ms, setup_ms: Math.max(0, ms - own), finished: !left });
    this.#left += left - 1;
  }

  #costs(name, ms) {
    if (!(ms > 0)) return;
    const one = this.#setup.get(name) ?? { ms: 0, times: 0 };
    this.#setup.set(name, { ms: one.ms + ms, times: one.times + 1 });
  }

  // Vitest 3 tells no end of a file that does not load.
  #broken() {
    for (const module of [...this.#open.values()]) if (module.state() === "failed") this.onTestModuleEnd(module);
  }

  #unended(keys, why) {
    for (const { file, project } of keys.map((key) => this.#files.get(key)))
      this.#put("case", { file, project, outcome: "failed", attempts: 1, message: `this file did not end: ${why}` });
  }

  onTestRunEnd(modules, errors, reason) {
    process.off("unhandledRejection", this.#stops);
    this.#broken();
    if (!this.vitest.config.dangerouslyIgnoreUnhandledErrors)
      for (const error of errors) this.#put("fault", { message: `${error.type ?? "Unhandled error"}: ${failure([error]).output}` });
    // A worker that crashed takes the results of its file with it, and Vitest names no file.
    if (errors.length && reason !== "interrupted") this.#unended([...this.#files.keys()], failure(errors).message);
    for (const module of modules) {
      this.#graph(module);
      this.#loaded(module);
    }
    this.opened?.finish();
    for (const [name, { ms, times }] of this.#setup) this.#put("setup", { name, ms, times });
    const left = reason === "interrupted" ? Math.max(this.#left, 1) : this.#left;
    this.#put("end", { lines: this.#lines, left });
  }

  // The server has a graph per environment. A suite can use more than one,
  // and several suites can share most of their imports.
  #graph(module) {
    const server = module.project?.vite;
    if (!server) return;
    const graphs = Object.values(server.environments ?? {}).map((env) => env.moduleGraph);
    if (!graphs.length) graphs.push(server.moduleGraph);
    const paths = new Set();
    const pending = graphs.map((graph) => graph?.getModuleById?.(module.moduleId));
    while (pending.length) {
      const node = pending.pop();
      if (!node || this.#visited.has(node)) continue;
      this.#visited.add(node);
      if (node.file) {
        const path = this.#path(node.file);
        if (path.startsWith("../") || path.split("/").includes("node_modules")) continue;
        if (node.transformResult) paths.add(path);
      }
      for (const child of node.importedModules ?? []) pending.push(child);
    }
    if (paths.size) this.#put("modules", { file: this.#place(module).file, paths: [...paths] });
  }

  // Vitest 5.1 and newer can keep a record of the modules that each file loaded.
  #loaded(module) {
    const { config, vite } = this.vitest;
    const path = join((this.vitest.viteConfig ?? vite.config).cacheDir, "dependencies.json");
    if (!config.experimental?.recordDependencies || !existsSync(path)) return;
    this.record ??= JSON.parse(readFileSync(path, "utf8"));
    const project = this.record.version === 2 ? this.record.projects[module.project.name] : undefined;
    const own = project?.files[relative(config.root, module.moduleId).replaceAll(sep, "/")];
    // A run of a part of a file keeps the record of an older run.
    if (!own || own.at < this.began) return;
    const paths = own.deps.map((index) => this.#path(resolve(config.root, project.modules[index])));
    this.#put("modules", { file: this.#place(module).file, paths });
  }

  #path(path) {
    return relative(this.#root, path).replaceAll(sep, "/");
  }

  #place(module) {
    return { file: this.#path(module.moduleId), project: module.project.name || undefined };
  }

  // Two cases of one file can share a name. They are numbered in the order of the file.
  #key(test) {
    if (!this.#names.has(test)) {
      const seen = new Map();
      for (const other of test.module.children.allTests()) {
        const count = (seen.get(other.fullName) ?? 0) + 1;
        seen.set(other.fullName, count);
        this.#names.set(other, count === 1 ? other.fullName : `${other.fullName}#${count}`);
      }
    }
    return { ...this.#place(test.module), name: this.#names.get(test) };
  }

  #put(t, fields) {
    const line = Buffer.from(`${JSON.stringify({ t, ...fields }, clean)}\n`);
    if (writeSync(this.fd, line) !== line.length) throw new Error("fastgate's event file took only a part of a line");
    this.#lines++;
  }
}

// Starts the test files nearest fastgate's change first. Vitest builds its sequencer from the
// config after `onInit`. Only Vitest's own order changes: a project's own sequencer, or a shuffle,
// keeps its order. The files of each project and each group stay together, as Vitest runs them.
function nearFirstFiles(vitest, root) {
  const answer = process.env.FASTGATE_NEAR;
  delete process.env.FASTGATE_NEAR;
  const sequence = vitest.config.sequence;
  const Own = sequence?.sequencer;
  if (!answer || Own?.name !== "BaseSequencer" || sequence.shuffle) return;
  const { nearFirst } = createRequire(import.meta.url)("./near.cjs");
  sequence.sequencer = class FastgateSequencer extends Own {
    async sort(files) {
      const sorted = await super.sort(files);
      let part = 0;
      const together = (spec, at) => (at && !sameRun(spec, sorted[at - 1]) ? ++part : part);
      return nearFirst(sorted, answer, root, (spec) => spec.moduleId, together, (spec) => lastTime(vitest, spec));
    }
  };
}

// Restricts Vitest to the exact files and folders fastgate chose, because Vitest's positional
// CLI filters match any path containing them as a substring.
function exactFiles(vitest) {
  const path = process.env.FASTGATE_FILES;
  delete process.env.FASTGATE_FILES;
  if (!path) return;
  const { files, dirs } = JSON.parse(readFileSync(path, "utf8"));
  const exact = new Set(files);
  const seen = new Map();
  const canonical = (file) => {
    let id = seen.get(file);
    if (id !== undefined) return id;
    try {
      id = realpathSync(file).replaceAll(sep, "/");
    } catch {
      id = file.replaceAll(sep, "/");
    }
    seen.set(file, id);
    return id;
  };
  const matches = (spec) => {
    const raw = spec.moduleId.replaceAll(sep, "/");
    if (exact.has(raw) || dirs.some((dir) => raw.startsWith(dir))) return true;
    const id = canonical(spec.moduleId);
    return exact.has(id) || dirs.some((dir) => id.startsWith(dir));
  };
  const sequence = vitest.config.sequence;
  const Own = sequence?.sequencer;
  if (!Own) return undefined;
  sequence.sequencer = class FastgateExactSequencer extends Own {
    async sort(specs) {
      return super.sort(specs.filter(matches));
    }
    async shuffle(specs) {
      return super.shuffle(specs.filter(matches));
    }
  };
  return matches;
}

// How long a file took last time, as Vitest's own order reads it. Vitest 3 and 4 know it by a key.
function lastTime({ cache, config }, spec) {
  if (cache.getTestSpecificationResult) return cache.getTestSpecificationResult(spec)?.duration;
  const file = relative(config.root, spec.moduleId).replaceAll(sep, "/");
  return cache.getFileTestResults?.(`${spec.project.name}:${file}`)?.duration;
}

function sameRun(a, b) {
  const [one, two] = [a.project, b.project];
  return (
    one.name === two.name &&
    one.config.sequence?.groupOrder === two.config.sequence?.groupOrder &&
    one.config.isolate === two.config.isolate
  );
}

function fileKey({ moduleId, project }) {
  return `${project.name}\0${moduleId}`;
}

function attempts(test) {
  const ran = test.attempts?.();
  if (ran?.length) return 1 + ran.filter((attempt) => attempt.retryIndex > 0).length;
  // Before Vitest 5.1 a repeat wipes the retries of the repeat before it, so the count proves nothing.
  if (test.options.retry && test.options.repeats) return undefined;
  return 1 + (test.diagnostic()?.retryCount ?? 0);
}

function failure(errors, log = "") {
  const told = errors.map((error) => [place(error), error.stack ?? error.message ?? String(error), error.diff].filter(Boolean).join("\n"));
  const output = told.join("\n\n") + (log && `\n--- console ---\n${log}`);
  const message = errors[0]?.message ?? String(errors[0]);
  return { message: message.slice(0, MESSAGE), output: output.slice(0, OUTPUT), dropped: Math.max(0, output.length - OUTPUT) };
}

// A file that does not parse is named beside the error, and in none of its text.
function place(error) {
  const { id, loc } = error?.__vitest_rollup_error__ ?? error ?? {};
  return id && loc?.line ? `at ${id}:${loc.line}:${loc.column ?? 0}` : undefined;
}

// Rust's strings cannot hold half of a surrogate pair, so it is written out.
function clean(_, value) {
  if (typeof value !== "string") return value;
  const half = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g;
  return value.replace(half, (unit) => `\\u${unit.charCodeAt(0).toString(16)}`);
}
