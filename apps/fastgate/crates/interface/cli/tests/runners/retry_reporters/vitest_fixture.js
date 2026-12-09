import { expect, test } from "vitest";

let attempt = 0;
test("passes on retry", { retry: 1 }, () => {
  expect(++attempt).toBe(2);
});
test("clean across repeats", { repeats: 1 }, () => {});
