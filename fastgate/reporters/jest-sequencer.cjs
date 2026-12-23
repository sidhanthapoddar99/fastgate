// Jest's own order with the test files nearest fastgate's change moved forward. A file that failed
// last time stays first, as Jest's own order has it. For Jest 29 and 30.
const { dirname, join } = require("node:path");
const { nearFirst } = require(join(__dirname, "near.cjs"));

// Read when Jest loads this file, before its reporters start and before any test sees them.
const answer = process.env.FASTGATE_NEAR;
const root = process.env.FASTGATE_ROOT;
delete process.env.FASTGATE_NEAR;

module.exports = class FastgateSequencer extends ownSequencer() {
  async sort(tests) {
    const sorted = await super.sort(tests);
    const failed = (test) => (this.hasFailed?.(test) ? 0 : 1);
    // Jest's own sort notes on each test how long it took last time.
    return nearFirst(sorted, answer, root, (test) => test.path, failed, (test) => test.duration);
  }
};

// Jest's default sequencer, found from where Jest found it: beside the jest-config this process
// has loaded, then from the project's Jest.
function ownSequencer() {
  const config = Object.keys(require.cache).find((path) => /[\\/]jest-config[\\/]build[\\/]/.test(path));
  const from = [config && dirname(config), process.cwd()].filter(Boolean);
  const found = require(require.resolve("@jest/test-sequencer", { paths: from }));
  return found.default ?? found;
}
