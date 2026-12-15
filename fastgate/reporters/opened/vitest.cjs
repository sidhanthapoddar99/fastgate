// The record of a Vitest test file: everything that its own worker opens and evaluates, and what Vite, in the main
// process, was asked for by the modules that the worker evaluated.
const path = require("node:path");
const threads = require("node:worker_threads");

const asked = new Map();
const lists = new Map();
const globs = new Set();
const runners = new Set();
const clean = (id) => id.replace(/[?#].*$/, "");

exports.install = (state) => {
  if (!state.worker) return;
  state.test = state.record();
  const port = threads.isMainThread ? process : threads.parentPort;
  const key = threads.isMainThread ? "send" : "postMessage";
  const given = port[key];
  port[key] = function (message, ...rest) {
    if (message?.type === "testfileFinished") state.safely(() => ended(state));
    return given.call(this, message, ...rest);
  };
};

let files = 0;
function ended(state) {
  const own = globalThis.__vitest_worker__;
  if (!own) return;
  const { files: ran, environment } = own.ctx;
  files += ran.length;
  if (files > 1) state.put("always", "it shares its process with other test files");
  if (/^[./]|[\\/].*[\\/]/.test(environment?.name ?? own.config.environment ?? "")) state.put("always", "it runs in an environment of the project");
  modules(own).forEach((file) => state.put("files", file));
  for (const { filepath } of ran) state.write({ test: state.inside(filepath), ...state.test });
}

// The files of the modules that a runner evaluated. A built-in or virtual module has none.
function modules(runner) {
  const found = [...(runner?.evaluatedModules?.idToModuleMap ?? [])].map(([id, node]) => clean(node.file ?? id));
  return found.filter((file) => path.isAbsolute(file));
}

// Called by the reporter before Vitest lists its test files.
exports.begin = (state, vitest) => {
  const { projects } = vitest;
  if (vitest.config.coverage?.enabled) state.why ??= "Vitest collects coverage, which needs every test file";
  for (const project of projects) {
    state.why ??= refusal(project.config);
    runners.add(project.runner);
    for (const file of [project.vite.config.configFile, ...project.vite.config.configFileDependencies]) {
      if (file) state.put("files", file);
    }
    Object.values(project.vite.environments).forEach((environment) => watch(state, environment.pluginContainer));
    leaveOut(state, project, vitest.config);
  }
  runners.add(vitest.runner);
};

function refusal({ isolate, pool, browser, typecheck, fsModuleCache, experimental }) {
  if (browser?.enabled) return "Vitest runs the tests in a browser";
  if (!isolate || !["forks", "threads"].includes(pool)) return "Vitest shares one process between test files";
  if (typecheck?.enabled) return "Vitest checks types, which reads every file";
  if (fsModuleCache || experimental?.fsModuleCache) return "Vitest keeps transformed modules (`fsModuleCache`), which hides what they import";
  if (experimental?.viteModuleRunner === false) return "Vitest runs without its module runner";
  return null;
}

function watch(state, container) {
  const { resolveId, transform } = container;
  container.resolveId = async function (request, importer, ...rest) {
    const from = importer && state.inside(clean(importer));
    if (from) {
      if (!asked.has(from)) asked.set(from, new Set());
      asked.get(from).add(state.ask(request, clean(importer)));
    } else if (importer && !/[\\/]node_modules[\\/]/.test(importer)) state.put("names", state.ask(request));
    const found = await resolveId.call(this, request, importer, ...rest);
    // An import whose path the code puts together names no importer. Any test file may have asked.
    if (!found && !importer) state.put("names", state.ask(request));
    return found;
  };
  container.transform = function (code, id, ...rest) {
    const file = state.inside(clean(id));
    if (code.includes("import.meta.glob")) globs.add(file);
    if (!lists.has(file)) lists.set(file, new Set());
    return state.listed.run(lists.get(file), () => transform.call(this, code, id, ...rest));
  };
}

// Vitest finds its test files as always. The ones whose result is kept leave the list. Only when they leave nothing, a
// run without test files is a pass: the same setting also passes a test file that holds no test, so it must not stay on.
let left = 0;
function leaveOut(state, project, config) {
  const kept = new Set(state.why ? [] : state.kept);
  const { globTestFiles } = project;
  const given = config.passWithNoTests;
  project.globTestFiles = async function (...args) {
    const found = await state.unseen.run(true, () => globTestFiles.apply(this, args));
    const testFiles = found.testFiles.filter((file) => !kept.has(state.inside(file)));
    left += testFiles.length;
    config.passWithNoTests = given || (left === 0 && kept.size > 0);
    return { ...found, testFiles };
  };
}

// Called by the reporter after the last test file: joins what Vite was asked for with the modules of each test file.
exports.more = (state, tests, shared) => {
  const join = (record) => {
    for (const file of record.files) {
      asked.get(file)?.forEach((name) => record.names.add(name));
      lists.get(file)?.forEach((folder) => record.folders.add(folder));
      if (globs.has(file)) record.always.add("it uses `import.meta.glob`");
    }
  };
  // Global setup files run in the main process.
  for (const file of [...runners].flatMap(modules).map(state.inside)) if (file) shared.files.add(file);
  const imported = new Set(Object.values(tests).flatMap(({ files: own }) => [...own]));
  for (const file of state.loaded) if (!imported.has(file)) shared.files.add(file);
  [...Object.values(tests), shared].forEach(join);
};
