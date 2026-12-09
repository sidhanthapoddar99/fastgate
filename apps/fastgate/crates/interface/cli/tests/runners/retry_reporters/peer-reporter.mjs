export default class PeerReporter {
  onTestRunEnd(modules) {
    for (const module of modules) {
      for (const test of module.children.allTests()) {
        if (test.task.annotations.some((annotation) => annotation.type === "fastgate.retries")) {
          throw new Error("peer reporter saw private retry annotations");
        }
      }
    }
  }
}
