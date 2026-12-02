import { JUnitReporter } from "vitest/node";

// Vitest 5.1 exposes each execution and distinguishes retries from repeats.
export default class FastgateJUnitReporter extends JUnitReporter {
  constructor() {
    super({ outputFile: process.env.FASTGATE_JUNIT });
  }

  async onTestRunEnd(modules, errors, reason) {
    const added = [];
    try {
      for (const module of modules) {
        for (const test of module.children.allTests()) {
          const attempts = test.attempts();
          if (!attempts.length || !attempts.every(validAttempt)) continue;
          const retries = attempts.filter((attempt) => attempt.retryIndex > 0).length;
          // The native JUnit reporter copies task annotations into testcase properties.
          const annotations = test.task.annotations;
          const annotation = { type: "fastgate.retries", message: String(retries) };
          annotations.push(annotation);
          added.push([annotations, annotation]);
        }
      }
      await super.onTestRunEnd(modules, errors, reason);
    } finally {
      for (const [annotations, annotation] of added) {
        const index = annotations.indexOf(annotation);
        if (index !== -1) annotations.splice(index, 1);
      }
    }
  }
}

function validAttempt(attempt) {
  return Number.isSafeInteger(attempt.retryIndex) && attempt.retryIndex >= 0;
}
