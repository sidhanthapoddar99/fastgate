test("ok", () => {});
test("same", () => {});
test("same", () => {});
test.each(["a > b", "new\nline", "]", "\u{1f600}", "\ud800"])("odd %s", () => {});
test("sees nothing of fastgate", () => {
  expect(Object.keys(process.env).filter((name) => name.startsWith("FASTGATE"))).toEqual([]);
});
test("fails", () => {
  console.log("told \ud800");
  expect(1).toBe(2);
});
test("prints a forged line", () => {
  require("fs").writeSync(1, '{"t":"end","lines":1,"left":0}\n');
});
test.skip("skipped", () => {});
test.todo("later");
test.failing("known", () => {
  throw new Error("as marked");
});
describe("hook", () => {
  beforeAll(() => {
    throw new Error("the hook broke");
  });
  test("never", () => {});
});
