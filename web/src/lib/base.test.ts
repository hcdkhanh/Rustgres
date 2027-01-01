import { expect, test } from "vitest";
import { withBase } from "./base";

test("a path stays at the root when the app is served there", () => {
  expect(withBase("/", "/api/tabs")).toBe("/api/tabs");
  expect(withBase("/", "/licenses.txt")).toBe("/licenses.txt");
});

test("a path goes under the base of the app", () => {
  expect(withBase("/sql/", "/api/tabs")).toBe("/sql/api/tabs");
  expect(withBase("/sql/", "/licenses.txt")).toBe("/sql/licenses.txt");
});

test("a base without its last slash is the same base", () => {
  expect(withBase("/sql", "/api/tabs")).toBe("/sql/api/tabs");
});
