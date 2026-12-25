import { api, request, type Cell, type Column } from "../api";
import type { Shown } from "./cells.svelte";
import { copyLater } from "./clipboard";
import { range } from "./scroll";
import type { GridState } from "./state.svelte";
import { sizeInCopy, toTsv } from "./text";

const MOST_ROWS = 10_000;
/** What the server reads in full at a time. */
const MOST_LONG = 500;
const MOST_BYTES = 10 * 1024 * 1024;

export type CopyFormat = "csv" | "json";

interface How {
  /** Tab-separated when it is not given. */
  as?: CopyFormat;
  /** Whether the whole rows are copied, and not only the selected cells. */
  rows?: boolean;
  headers?: boolean;
}

/** Copies the selected cells as they are on screen, staged values included. Copies all of them or nothing. */
export async function copy(grid: GridState, how: How = {}) {
  const stop = new AbortController();
  const text = collect(grid, how, stop.signal).catch((e) => {
    throw stop.signal.aborted ? new Error("Nothing was copied, because it was stopped.") : e;
  });
  await copyLater(grid.of.tab.waitFor(text, () => stop.abort()));
}

async function collect({ of, cells, selection }: GridState, { as, rows: whole, headers }: How, signal: AbortSignal): Promise<string> {
  const { result, table } = of;
  if (!cells.total) {
    if (result.end === undefined) throw new Error("Nothing was copied, because no rows are here yet.");
    if (!as) throw new Error("There are no rows to copy.");
    return encode(as, result.columns, [], signal);
  }
  const { top, bottom } = selection.range;
  const [left, right] = whole ? [0, result.columns.length - 1] : [selection.range.left, selection.range.right];
  if (bottom - top >= MOST_ROWS) throw new Error("Copy up to 10,000 rows at a time, or export the result.");
  // These changes are in the copy, whatever is staged or shown while it waits.
  const changes = table?.changes;
  await cells.load(top, bottom, "Nothing was copied");
  signal.throwIfAborted();
  const places = range(left, right + 1);
  const columns = places.map((column) => result.columns[column]!);
  const names = columns.map(({ name }) => (as === "json" ? name : undefined));
  let size = 0;
  const shown = range(top, bottom + 1).map((row) => {
    const values = places.map((column) => cells.current(row, column, changes));
    values.forEach((cell, i) => (size += sizeInCopy(cell, names[i])));
    if (size > MOST_BYTES) throw new Error("Copy up to 10 MB at a time, or export the result.");
    return values;
  });
  const rows = await inFull(of, shown, top - cells.lead, left, signal);
  if (as) return encode(as, columns, rows, signal);
  // A single value mostly goes to other programs, which want it without quotes.
  if (rows.length === 1 && columns.length === 1 && !headers) return rows[0]![0] ?? "";
  return toTsv(headers ? [columns.map(({ name }) => name), ...rows] : rows);
}

/** The text of a file with these rows. */
async function encode(format: CopyFormat, columns: Column[], rows: (string | null)[][], signal: AbortSignal) {
  const reply = await request("POST", "/export", { format, name: "copy", columns, rows }, { signal });
  return reply.text();
}

/** Reads the values that are here only in part. `top` and `left` are the place of the first cell in the result. */
async function inFull({ tab, result }: Shown, rows: Cell[][], top: number, left: number, signal: AbortSignal): Promise<(string | null)[][]> {
  const isLong = (cell: Cell) => cell !== null && typeof cell === "object";
  const wanted = rows
    .map((row, i) => ({ row: top + i, columns: row.flatMap((cell, column) => (isLong(cell) ? [left + column] : [])) }))
    .filter(({ columns }) => columns.length);
  if (wanted.length) {
    const count = wanted.reduce((sum, { columns }) => sum + columns.length, 0);
    if (count > MOST_LONG) throw new Error(`Copy up to ${MOST_LONG} long values at a time, or export the result.`);
    if (!result.canOpenCells) {
      throw new Error("Nothing was copied, because the result is closed and only the start of its long values is here.");
    }
    const path = `/tabs/${tab.id}/results/${result.resultId}/cells`;
    const { values } = await api<{ values: (string | null)[][] }>("POST", path, { cells: wanted }, { signal });
    wanted.forEach(({ row, columns }, i) => columns.forEach((column, j) => (rows[row - top]![column - left] = values[i]![j]!)));
  }
  return rows as (string | null)[][];
}
