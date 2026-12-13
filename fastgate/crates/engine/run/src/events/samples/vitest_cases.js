import { beforeAll, describe, expect, test } from "vitest";
import "./dep.js";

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
let runs = 0;
test("flaky", { retry: 2 }, () => {
  if (runs++ < 1) throw new Error("once");
});
test("repeats", { repeats: 2 }, () => {});
test.skip("skipped", () => {});
test.todo("later");
test.fails("known", () => {
  throw new Error("as marked");
});
describe("hook", () => {
  beforeAll(() => {
    throw new Error("the hook broke");
  });
  test("never", () => {});
});
