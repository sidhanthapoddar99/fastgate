// Records what each Vitest or Jest test file opens, looks for, lists and imports. Node loads this file before the tool,
// and it loads itself into the workers that the tool starts. A fault in here ends the record and never the test.
const { AsyncLocalStorage } = require("node:async_hooks");
const child = require("node:child_process");
const fs = require("node:fs");
const mod = require("node:module");
const path = require("node:path");
const { fileURLToPath } = require("node:url");
const threads = require("node:worker_threads");

// The real functions, because the ones that every other module sees are replaced below.
const { appendFileSync, readFileSync, readdirSync } = fs;
const real = fs.realpathSync.native;
const { FASTGATE_OPENED: out, FASTGATE_OPENED_WORKER: worker } = process.env;
const KEY = Symbol.for("fastgate.opened");
const KINDS = ["files", "folders", "trees", "names", "always", "wrote"];

const sets = (_, value) => (value instanceof Set ? [...value] : value);

function begin() {
  const state = {
    ...JSON.parse(readFileSync(path.join(out, "plan.json"), "utf8")),
    worker: !!worker,
    // What belongs to no single test file, and what belongs to the test file that runs now.
    shared: record(),
    test: null,
    // The source files that Vite loaded as modules. Each belongs to the test files that imported it.
    loaded: new Set(),
    // Set while the tool lists its own test files, which no test sees.
    unseen: new AsyncLocalStorage(),
    // Set while Jest transforms a file.
    transform: new AsyncLocalStorage(),
    // The folders that Vite lists while it transforms one module, such as for an import whose name has a variable part.
    listed: new AsyncLocalStorage(),
    // Why nothing may be kept, such as a fault in here.
    why: null,
  };
  Object.assign(state, tools(state));
  state.safely(() => {
    if (!mod.registerHooks) throw new Error(`Node ${process.version} has no synchronous module hooks`);
    wrapFiles(state);
    wrapModules(state);
    wrapPrograms(state);
    state.hook = require(`./${state.tool}.cjs`);
    state.hook.install(state);
    mod.syncBuiltinESMExports();
  });
  return state;
}

function record() {
  // `given` holds the spellings that were looked at already.
  const given = Object.defineProperty({}, "given", { value: new Set() });
  return Object.assign(given, Object.fromEntries(KINDS.map((kind) => [kind, new Set()])));
}

function tools(state) {
  const inside = insideOf(state.root);
  let busy = false;

  function safely(work) {
    try {
      return work();
    } catch (error) {
      state.why ??= `the recorder failed: ${error?.message ?? error}`;
    }
  }

  // `look` says that only the existence of the path was asked.
  function put(kind, given, look = false) {
    if (busy || state.why) return;
    const transform = state.transform.getStore();
    const where = transform ? state.shared : (state.test ?? state.shared);
    const spelled = state.test && !transform && typeof given === "string" && `${kind}:${given}`;
    if (spelled && where.given.has(spelled)) return;
    busy = true;
    safely(() => {
      const value = kind === "names" || kind === "always" ? given : inside(given);
      if (spelled && (kind === "names" || path.isAbsolute(given))) where.given.add(spelled);
      if (value === null || (!value && kind === "names") || where[kind].has(value)) return;
      if (where === state.shared && where[kind] !== where.names && own(state, kind, value, look, transform)) return;
      where[kind].add(value);
      if (transform) appendFileSync(state.transforms, `${JSON.stringify([kind, value])}\n`);
      // A worker can end at any time after its last test file.
      else if (state.worker && where === state.shared) write({ shared: { [kind]: [value] } });
    });
    busy = false;
  }

  // The name that a new file would need to answer the import.
  function ask(request, importer) {
    let asked = String(request).replace(/[?#].*$/, "");
    if (importer && /^\.{1,2}(?:[\\/]|$)/.test(asked)) asked = path.resolve(path.dirname(importer), asked);
    return path.basename(asked);
  }

  function write(fields) {
    const line = JSON.stringify({ why: state.why ?? undefined, ...fields }, sets);
    appendFileSync(path.join(out, `${process.pid}-${threads.threadId}.jsonl`), `${line}\n`);
  }

  // Joins what the workers wrote into the one file that fastgate reads.
  function finish() {
    const tests = {};
    const shared = state.shared;
    const add = (to, from) => KINDS.forEach((kind) => (from[kind] ?? []).forEach((value) => to[kind].add(value)));
    const lines = (file) => readFileSync(file, "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line));
    safely(() => {
      for (const file of readdirSync(out).filter((name) => name.endsWith(".jsonl"))) {
        for (const line of lines(path.join(out, file))) {
          if (line.shared) add(shared, line.shared);
          if (line.why) state.why ??= line.why;
          if (line.test) add((tests[line.test] ??= record()), line);
        }
      }
      if (state.transforms && fs.existsSync(state.transforms)) {
        for (const [kind, value] of lines(state.transforms)) shared[kind].add(value);
      }
      state.hook.more?.(state, tests, shared);
      handedOver(tests);
    });
    safely(() => fs.writeFileSync(path.join(out, "opened.json"), JSON.stringify({ v: 1, why: state.why, shared, tests }, sets)));
  }

  return { inside, safely, put, ask, write, finish, record };
}

// Gives the path below the root with `/`, or null for one outside it and for one of an installed package.
function insideOf(root, paths = path, known = real) {
  const folders = new Map();
  // Gives the letter case that the disk holds, and the folder behind each link, such as `/tmp` on macOS. A folder that
  // is not there lies in one that is.
  function folder(given) {
    let there = folders.get(given);
    if (there) return there;
    const above = paths.dirname(given);
    try {
      there = known(given);
    } catch {
      there = above === given ? given : paths.join(folder(above), paths.basename(given));
    }
    folders.set(given, there);
    return there;
  }
  return (given) => {
    let file = given;
    if (file instanceof URL || (typeof file === "string" && file.startsWith("file:"))) file = fileURLToPath(file, { windows: paths === path.win32 });
    if (Buffer.isBuffer(file)) file = file.toString();
    if (typeof file !== "string" || file.includes("\0")) return null;
    file = paths.resolve(file);
    const below = paths.relative(root, paths.join(folder(paths.dirname(file)), paths.basename(file)));
    if (paths.isAbsolute(below) || below === ".." || below.startsWith(`..${paths.sep}`)) return null;
    return /(?:^|[\\/])node_modules(?:[\\/]|$)/.test(below) ? null : below.replaceAll(paths.sep, "/");
  };
}

// Whether the tool itself reads `value`, and no test needs it for that: a source file that it hands to the test files,
// which have it in their own records, one whose text it shows beside an error, or a look at what is there.
function own(state, kind, value, look, transform) {
  if (transform) return value === transform.file;
  if (state.unseen.getStore()) return true;
  const first = callers().find(({ file }) => !/^$|^node:|[\\/](?:graceful-fs|fdir|tinyglobby)[\\/]/.test(file));
  if (!first) return false;
  if (/[\\/]vite[\\/]dist[\\/]/.test(first.file)) {
    const listed = kind === "folders" && state.listed.getStore();
    if (listed) return listed.add(value);
    if (first.name === "loadAndTransform") state.loaded.add(value);
    return look || first.name === "loadAndTransform";
  }
  return /[\\/](?:vitest[\\/]dist|jest-(?:haste-map|runner|runtime|resolve|message-util)|@jest[\\/]reporters|source-map-support)[\\/]/.test(first.file);
}

// A test file that reads what another one wrote needs that one to run before it.
function handedOver(tests) {
  const writers = new Map();
  for (const one of Object.values(tests)) for (const file of one.wrote) writers.set(file, [...(writers.get(file) ?? []), one]);
  for (const one of Object.values(tests)) {
    for (const file of [...one.files, ...one.folders]) {
      for (const other of writers.get(file) ?? []) {
        if (other !== one) [one, other].forEach(({ always }) => always.add("one test file reads what another one writes"));
      }
    }
  }
  for (const one of Object.values(tests)) delete one.wrote;
}

function callers() {
  const { prepareStackTrace, stackTraceLimit } = Error;
  const held = {};
  Error.stackTraceLimit = 30;
  Error.prepareStackTrace = (_, sites) => sites;
  try {
    Error.captureStackTrace(held, callers);
    const sites = held.stack.map((site) => ({ file: site.getFileName() ?? "", name: site.getFunctionName() ?? "" }));
    return sites.filter(({ file }) => file !== __filename);
  } finally {
    Error.prepareStackTrace = prepareStackTrace;
    Error.stackTraceLimit = stackTraceLimit;
  }
}

// Puts a function around `owner[key]` that first calls `before`, and that looks the same from outside.
function replace(owner, key, before) {
  const given = owner[key];
  if (typeof given !== "function") return;
  const wrapped = function (...args) {
    before(...args);
    return given.apply(this, args);
  };
  for (const own of Reflect.ownKeys(given)) {
    if (own !== "prototype") Object.defineProperty(wrapped, own, Object.getOwnPropertyDescriptor(given, own));
  }
  owner[key] = wrapped;
}

function wrapFiles({ put }) {
  const read = (file) => put("files", file);
  const look = (file) => put("files", file, true);
  const write = (file) => put("wrote", file);
  const reads = (flags = "r") => (typeof flags === "string" ? !/^[wa]x?$/.test(flags) : !(flags & fs.constants.O_WRONLY));
  for (const [owner, ends] of [[fs, ["", "Sync"]], [fs.promises, [""]]]) {
    for (const end of ends) {
      for (const key of ["readFile", "copyFile", "rename", "link"]) replace(owner, key + end, read);
      for (const key of ["stat", "lstat", "access", "exists", "readlink", "realpath"]) replace(owner, key + end, look);
      if (owner[`realpath${end}`]?.native) replace(owner[`realpath${end}`], "native", look);
      replace(owner, `open${end}`, (file, flags) => (reads(typeof flags === "function" ? "r" : flags) ? read : write)(file));
      for (const key of ["writeFile", "appendFile", "mkdir", "unlink", "rm", "truncate"]) replace(owner, key + end, write);
      for (const key of ["copyFile", "rename", "link", "symlink"]) replace(owner, key + end, (_, to) => write(to));
      for (const key of ["readdir", "opendir"]) {
        replace(owner, key + end, (folder, how) => put(how?.recursive ? "trees" : "folders", folder, true));
      }
      replace(owner, `cp${end}`, () => put("always", "it copies a folder"));
      replace(owner, `glob${end}`, (pattern, how) => {
        const below = [pattern].flat().every((one) => !path.isAbsolute(one) && !one.includes(".."));
        if (below) put("trees", how?.cwd ?? process.cwd(), true);
        else put("always", "it searches above its folder with `fs.glob`");
      });
    }
  }
  replace(fs, "createReadStream", read);
  replace(fs, "createWriteStream", write);
  replace(fs, "openAsBlob", read);
}

// The tools' own addons. None reads a file of the project that decides a result and that no other rule covers.
const ADDONS = /[\\/](?:@unrs|@swc|@rollup|@rolldown|@oxc-[a-z-]+|@esbuild|unrs-resolver|lightningcss[a-z0-9-]*|fsevents)[\\/]/;

function wrapModules(state) {
  const { put, ask } = state;
  state.builtin = (id) => {
    if (/^(?:node:)?(?:sqlite|wasi)$/.test(String(id))) put("always", `it uses \`${id}\``);
  };
  replace(process, "getBuiltinModule", state.builtin);
  replace(process, "binding", () => put("always", "it uses `process.binding`"));
  replace(process, "dlopen", (_, file) => {
    if (state.test || !ADDONS.test(file)) put("always", `it loads the addon \`${path.basename(String(file))}\``);
  });
  mod.registerHooks({
    resolve(request, context, next) {
      const from = context.parentURL;
      if (from?.startsWith("file:") && !from.includes("/node_modules/")) put("names", ask(request, fileURLToPath(from)));
      const found = next(request, context);
      if (found.url.startsWith("node:")) state.builtin(found.url);
      else if (found.url.startsWith("file:") && !found.url.includes("/node_modules/")) put("files", found.url);
      return found;
    },
  });
}

function wrapPrograms(state) {
  const { put } = state;
  const workers = /[\\/](?:vitest[\\/]dist[\\/]workers[\\/]|jest-worker[\\/]build[\\/](?:workers[\\/])?(?:process|thread)Child)/;
  const starts = (file) => put("always", `it starts \`${path.basename(String(file).split(" ")[0])}\``);
  // Programs that the tools start for themselves: esbuild's server, and the `find` with which Jest lists files.
  const known = (file) => !state.test && /^(?:esbuild|find)(?:\.exe)?$/.test(path.basename(String(file)));
  const { spawn } = child.ChildProcess.prototype;
  child.ChildProcess.prototype.spawn = function (how) {
    if (!state.test && how.args?.some((arg) => workers.test(arg))) {
      how.args.splice(1, 0, "--require", __filename);
      how.envPairs?.push(`FASTGATE_OPENED=${out}`, "FASTGATE_OPENED_WORKER=1");
    } else if (!known(how.file)) starts(how.file);
    return spawn.call(this, how);
  };
  for (const key of ["spawnSync", "execFileSync", "execSync"]) replace(child, key, starts);
  const { Worker } = threads;
  threads.Worker = class extends Worker {
    constructor(file, how) {
      const tool = !state.test && workers.test(String(file));
      if (!tool) put("always", "it starts a worker thread");
      const env = () => ({ ...(how?.env ?? process.env), FASTGATE_OPENED: out, FASTGATE_OPENED_WORKER: "1" });
      super(file, tool ? { ...how, env: env(), execArgv: ["--require", __filename, ...(how?.execArgv ?? [])] } : how);
    }
  };
  Object.defineProperty(threads.Worker, "name", { value: "Worker" });
}

exports.insideOf = insideOf;

if (out && !globalThis[KEY]) {
  // No test sees how it was started.
  delete process.env.FASTGATE_OPENED;
  delete process.env.FASTGATE_OPENED_WORKER;
  const at = process.execArgv.findIndex((arg, i) => arg === "--require" && process.execArgv[i + 1] === __filename);
  if (at >= 0) process.execArgv.splice(at, 2);
  Object.defineProperty(globalThis, KEY, { value: begin() });
}
