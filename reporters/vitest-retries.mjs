import { JUnitReporter } from "vitest/node";

const PROPERTY = "fastgate.retries";
const RESERVED_PROPERTIES = new Set([PROPERTY, "fastgate.retry-count-unknown"]);

// Vitest 5.1 exposes each execution and distinguishes retries from repeats.
export default class FastgateJUnitReporter extends JUnitReporter {
  #outputFile;

  constructor() {
    const outputFile = process.env.FASTGATE_JUNIT?.trim();
    super({ outputFile });
    this.#outputFile = outputFile;
  }

  onInit(context) {
    if (this.#outputFile) return super.onInit(context);
  }

  onTestRunEnd(modules, errors, reason) {
    if (!this.#outputFile) return;
    // Vitest runs reporters concurrently. Only the private task tree gets properties.
    return super.onTestRunEnd(modules.map(projectModule), errors, reason);
  }
}

function projectModule(module) {
  const retryCounts = new Map();
  const children = module?.children;
  const tests = typeof children?.allTests === "function" ? children.allTests() : undefined;
  if (typeof tests?.[Symbol.iterator] === "function") {
    for (const test of tests) {
      const count = retries(test);
      if (count !== undefined) retryCounts.set(test.task, count);
    }
  }
  return { task: projectTask(module.task, retryCounts), project: module.project };
}

function projectTask(task, retryCounts) {
  if (!task || typeof task !== "object") {
    throw new TypeError("Vitest returned an invalid JUnit task");
  }
  if (task.type === "suite") {
    if (!Array.isArray(task.tasks)) {
      throw new TypeError("Vitest returned a JUnit suite without tasks");
    }
    return { ...task, tasks: task.tasks.map((child) => projectTask(child, retryCounts)) };
  }
  if (task.type !== "test") return task;
  const annotations = Array.isArray(task.annotations)
    ? task.annotations.filter((annotation) => annotation && !RESERVED_PROPERTIES.has(annotation.type))
    : [];
  const count = retryCounts.get(task);
  if (count !== undefined) {
    annotations.push({ type: PROPERTY, message: String(count) });
  }
  return { ...task, annotations };
}

function retries(test) {
  if (typeof test?.attempts !== "function" || !Array.isArray(test.task?.annotations)) return;
  const attempts = test.attempts();
  if (!Array.isArray(attempts) || !attempts.length || !attempts.every(validAttempt)) return;
  return attempts.filter((attempt) => attempt.retryIndex > 0).length;
}

function validAttempt(attempt) {
  return Number.isSafeInteger(attempt?.retryIndex) && attempt.retryIndex >= 0;
}
