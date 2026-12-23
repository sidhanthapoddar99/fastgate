// Puts the test files nearest fastgate's change first, from the answer that fastgate writes beside
// the run: each file, relative to the project root, with its rank, the lowest first. A change to
// shared code can have many near files, so they take turns with the files the tool knows to take
// longest: a long file that starts last would hold up the whole run. Shared by the Jest sequencer
// and the Vitest reporter.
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

// `files` in the tool's order, with the near ones moved forward. Nothing is added or dropped. `path`
// gives a file's absolute path, `before` a number that must stay in order, and `time` how long the
// file took last time, where the tool knows it.
function nearFirst(files, answer, root, path, before, time) {
  const known = answer && root !== undefined && ranks(answer);
  if (!known) return files;
  const parts = new Map();
  files.forEach((file, at) => {
    const rank = known[relative(root, path(file)).replaceAll(sep, "/")];
    const part = before(file, at);
    if (!parts.has(part)) parts.set(part, []);
    parts.get(part).push({ file, rank, time: time(file) });
  });
  const inOrder = [...parts].sort(([a], [b]) => a - b);
  return inOrder.flatMap(([, part]) => inTurn(part)).map(({ file }) => file);
}

// The nearest file, then the longest, then the next nearest, until no near file is left. The rest
// keep the tool's order, and so do near files of one rank. A file with no time yet takes no turn
// as a long one, so in a first run the near files all come first.
function inTurn(files) {
  const near = files.filter(({ rank }) => typeof rank === "number").sort((a, b) => a.rank - b.rank);
  const long = files.filter(({ time }) => typeof time === "number").sort((a, b) => b.time - a.time);
  const turns = near.flatMap((file, at) => (at < long.length ? [file, long[at]] : [file]));
  return [...new Set([...turns, ...files])];
}

module.exports = { nearFirst };
