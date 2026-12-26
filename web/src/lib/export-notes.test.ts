import { expect, test } from "vitest";
import type { Column, Styles } from "./api";
import { notes, refusal } from "./export-notes";
import type { Result } from "./result.svelte";

const of = (columns: Partial<Column>[], rest: Partial<Result> = {}) =>
  ({ columns: columns.map((column) => ({ name: "a", typeName: "text", ...column })), limited: false, ...rest }) as Result;
const all = (...args: Parameters<typeof notes>) => notes(...args).join(" ");

test("nothing is said when a file lacks nothing", () => {
  for (const format of ["csv", "tsv", "json", "jsonl", "markdown"] as const) expect(notes(format, of([{}]), 0)).toEqual([]);
  expect(refusal("insert", of([{}]))).toBeNull();
});

test("changes that are not applied are not in the file", () => {
  expect(all("csv", of([{}]), 1)).toContain("1 change that you have not applied is not in the file");
  expect(all("csv", of([{}]), 1200)).toContain("1,200 changes that you have not applied are not in the file");
});

test("what the row limit cut off is said", () => {
  expect(all("csv", of([{}], { limit: 500, limited: true, total: 500 }), 0)).toContain("only the first 500 rows");
  expect(all("csv", of([{}], { limit: 500 }), 0)).toContain("at most 500 rows");
  expect(all("csv", of([{}], { limit: 500, total: 20 }), 0)).toBe("");
});

test("a JSON null is told apart only where the format cannot", () => {
  const result = of([{ name: "x" }, { name: "doc", typeName: "jsonb" }, { name: "raw", typeName: "json" }]);
  for (const format of ["json", "jsonl"] as const) expect(all(format, result, 0)).toContain("null in “doc” and “raw”");
  for (const format of ["csv", "tsv", "markdown"] as const) expect(all(format, result, 0)).toBe("");
});

test("a script tells what it leaves out and what it does not move", () => {
  const result = of([{ name: "id", fill: "identity" }, { name: "n", fill: "sequence" }, { name: "sum", fill: "generated" }]);
  for (const format of ["insert", "copy"] as const) {
    expect(all(format, result, 0)).toContain("“sum” is left out, because Postgres generates it");
    expect(all(format, result, 0)).toContain("The sequences of “id” and “n” are not moved");
  }
  expect(all("csv", result, 0)).toBe("");
});

test("many names are not all listed", () => {
  const columns = Array.from({ length: 9 }, (_, i) => ({ name: `c${i}`, fill: "generated" as const }));
  expect(all("copy", of(columns), 0)).toContain("“c0”, “c1”, “c2” and 6 others are left out, because Postgres generates them");
});

test.each([
  ["money", "money", "::numeric,", "type numeric too"],
  ["money[]", "money", "::numeric[]", "type numeric[] too"],
  ["regclass", "names", "::oid", "same database"],
  ["regtype[]", "names", "::oid[]", "same database"],
  ["price_range", "money", "one by one", "leave the column out"],
  ["float8", "floats", "SET extra_float_digits = 1;", "stay in that tab"],
] as const)("a script with %s is refused with a way out", (typeName, depends, ...ways) => {
  const result = of([{ name: "ok" }, { name: "bad", typeName, depends }]);
  for (const format of ["insert", "copy"] as const) {
    expect(refusal(format, result)).toContain("“bad”");
    for (const way of ways) expect(refusal(format, result)).toContain(way);
  }
  expect(refusal("csv", result)).toBeNull();
});

test("a column that is not written refuses nothing", () => {
  expect(refusal("insert", of([{ typeName: "money", depends: "money", fill: "generated" }]))).toBeNull();
});

test.each<[Styles, string]>([
  [{ date: "German" }, "Run SET DateStyle = 'ISO'; in"],
  [{ interval: "iso_8601" }, "Run SET IntervalStyle = 'postgres'; in"],
  [{ date: "German", interval: "iso_8601" }, "Run SET DateStyle = 'ISO'; SET IntervalStyle = 'postgres'; in"],
])("a script with another style is refused with the setting to change", (styles, way) => {
  expect(refusal("copy", of([{}], { styles }))).toContain(way);
  expect(refusal("json", of([{}], { styles }))).toBeNull();
});

test("a result without columns is refused where the server refuses it", () => {
  for (const format of ["tsv", "markdown", "insert", "copy"] as const) expect(refusal(format, of([]))).toContain("only as CSV, JSON or JSONL");
  for (const format of ["csv", "json", "jsonl"] as const) expect(refusal(format, of([]))).toBeNull();
});
