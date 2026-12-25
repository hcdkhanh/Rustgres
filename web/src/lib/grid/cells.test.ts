import { expect, test } from "vitest";
import type { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import { Cells } from "./cells.svelte";

test("rows that cannot be had are not taken for empty ones", async () => {
  // Such as one that is counted, but was not in the page that Postgres sent.
  const rows = [["a"], undefined];
  const result = { total: 2, known: 2, canPage: false, row: (row: number) => rows[row] } as unknown as Result;
  const cells = new Cells({ result, tab: { shown: result } as unknown as Tab });
  await cells.load(0, 0, "Nothing was copied");
  await expect(cells.load(0, 1, "Nothing was copied")).rejects.toThrow("Nothing was copied, because some of the selected rows could not be loaded.");
});
