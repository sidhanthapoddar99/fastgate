// The record of a Jest test file: what its sandbox opens between the start and the end of its runtime. Jest gives each
// test file its own modules, also where several run in one process.
const Module = require("node:module");

exports.install = (state) => {
  const load = Module._load;
  Module._load = function (request, ...rest) {
    const found = load.call(this, request, ...rest);
    if (request === "jest-runtime") state.safely(() => wrapRuntime(state, found));
    if (request === "@jest/core") state.safely(() => leaveOut(state, found));
    return found;
  };
};

const done = new WeakSet();
function once(object) {
  if (done.has(object)) return false;
  done.add(object);
  return true;
}

function wrapRuntime(state, exports) {
  if (!once(exports)) return;
  const Runtime = exports.default;
  exports.default = class extends Runtime {
    // Jest lists the project's files here, to find the test files and the modules with a name of their own.
    static async createHasteMap(...args) {
      const map = await super.createHasteMap(...args);
      const { build } = map;
      map.build = () => state.unseen.run(true, () => build.call(map));
      return map;
    }

    constructor(...args) {
      const [, , resolver, transformer, , , file] = args;
      state.test = state.record();
      state.put("files", file);
      state.safely(() => {
        wrapResolver(state, resolver);
        wrapTransformer(state, transformer);
      });
      super(...args);
      Object.defineProperty(this, "fastgateFile", { value: file, enumerable: false });
    }

    teardown(...args) {
      try {
        return super.teardown(...args);
      } finally {
        const own = state.test;
        state.test = null;
        if (own) state.safely(() => state.write({ test: state.inside(this.fastgateFile), ...own }));
      }
    }
  };
}

// Every import of a test file asks the resolver, also one that Jest answers from an earlier test file in the process.
function wrapResolver(state, resolver) {
  if (!once(resolver)) return;
  const asks = (at, from, folder) => (...args) => {
    const [request, importer] = [args[at], folder ? `${args[from]}/.` : args[from]];
    // A package's own files stay inside it. Any other request can be answered by a file of the project.
    const inside = /^\./.test(request) && /[\\/]node_modules[\\/]/.test(importer);
    if (typeof request === "string" && !inside) state.put("names", state.ask(request, importer));
  };
  const sees = (found) => {
    if (typeof found === "string" && /\.node(?![\w.-])/.test(found)) state.put("always", "it loads a native addon");
    return found;
  };
  for (const key of ["getModuleID", "getModuleIDAsync"]) around(resolver, key, asks(2, 1), sees);
  for (const key of ["resolveModule", "resolveModuleAsync", "getMockModule"]) around(resolver, key, asks(1, 0), sees);
  around(resolver, "resolveModuleFromDirIfExists", asks(1, 0, true), sees);
  around(resolver, "isCoreModule", (name) => state.builtin(name), (found) => found);
}

// Jest keeps what a transformer made, so a later run does not see what the transformer read. Those paths are kept
// beside that cache, and count for every test file.
function wrapTransformer(state, transformer) {
  if (!once(transformer)) return;
  for (const key of ["transform", "transformAsync", "transformJson"]) {
    const given = transformer[key];
    transformer[key] = function (file, ...rest) {
      return state.transform.run({ file: state.inside(file) }, () => given.call(this, file, ...rest));
    };
  }
}

function around(owner, key, before, after) {
  const given = owner[key];
  if (typeof given !== "function") throw new Error(`Jest's resolver has no \`${key}\``);
  owner[key] = function (...args) {
    before(...args);
    const found = given.apply(this, args);
    return typeof found?.then === "function" ? found.then(after) : after(found);
  };
}

// Jest finds its test files as always. The ones whose result is kept leave the list.
function leaveOut(state, { SearchSource }) {
  if (!once(SearchSource)) return;
  const kept = new Set(state.kept);
  const { getTestPaths } = SearchSource.prototype;
  SearchSource.prototype.getTestPaths = async function (...args) {
    const found = await getTestPaths.apply(this, args);
    return { ...found, tests: found.tests.filter((test) => !kept.has(state.inside(test.path))) };
  };
}

// Called by the reporter, with Jest's own settings, before the first test file.
exports.begin = (state, config) => {
  if (config.collectCoverage) state.why ??= "Jest collects coverage, which needs every test file";
};
