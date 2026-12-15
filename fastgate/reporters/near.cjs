// Puts the test files nearest fastgate's change first, from the answer that fastgate writes beside
// the run: each file, relative to the project root, with its rank, the lowest first. Shared by the
// Jest sequencer and the Vitest reporter.
const { readFileSync } = require("node:fs");
const { relative, sep } = require("node:path");

// The ranks, or nothing when the answer is not there yet or cannot be read. Then the tool keeps its
// own order, because the order only makes a failure show sooner.
function ranks(path) {
  try {
    const value = JSON.parse(readFileSync(path, "utf8"));
    return value && typeof value === "object" && !Array.isArray(value) ? value : undefined;
  } catch {
    return undefined;
  }
}

// `files` in the tool's order, sorted by `before` and then by rank. The sort is stable, so files
// of one rank, and the files the answer does not name, keep the tool's order. Nothing is added or
// dropped. `path` gives a file's absolute path, and `before` a number that must stay in order.
function nearFirst(files, answer, root, path, before) {
  const known = answer && root !== undefined && ranks(answer);
  if (!known) return files;
  const rank = (file) => {
    const found = known[relative(root, path(file)).replaceAll(sep, "/")];
    return typeof found === "number" ? found : Infinity;
  };
  const keyed = files.map((file, at) => ({ file, first: before(file, at), rank: rank(file) }));
  const order = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
  keyed.sort((a, b) => order(a.first, b.first) || order(a.rank, b.rank));
  return keyed.map(({ file }) => file);
}

module.exports = { nearFirst };
