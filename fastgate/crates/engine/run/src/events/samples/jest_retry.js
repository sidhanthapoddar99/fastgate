jest.retryTimes(2);
let runs = 0;
test("flaky", () => {
  if (runs++ < 1) throw new Error("once");
});
test("clean", () => {});
