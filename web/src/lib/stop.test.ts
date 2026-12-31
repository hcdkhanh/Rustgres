import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { CatalogObject } from "./catalog.svelte";
import { prepare } from "./export";
import { Cells } from "./grid/cells.svelte";
import { copy } from "./grid/copy";
import type { GridState } from "./grid/state.svelte";
import { Result } from "./result.svelte";
import { Tab } from "./tab.svelte";

// What a page has, and these modules look for when they are loaded.
vi.hoisted(() => Object.assign(globalThis, { addEventListener() {}, localStorage: { getItem: () => null, setItem() {} } }));
vi.mock("./layout.svelte", () => ({ layout: { results: true }, setLayout() {} }));
vi.mock("./grid/clipboard", () => ({ copyLater: async (text: Promise<string>) => !!(await text) }));
vi.mock("./history.svelte", () => ({ history: { changed() {} } }));
vi.mock("./app.svelte", () => ({ app: { notice: null, fileNotice: null, exportPanel: null, connectionId: null }, ask: vi.fn(), report: vi.fn() }));

/** What was asked of the server, and how to answer the latest of each. */
let sent: string[];
let answer: Record<string, () => Promise<void>>;
let tab: Tab;
let result: Result;

beforeEach(() => {
  vi.useFakeTimers();
  sent = [];
  answer = {};
  tab = new Tab({ id: "t", connectionId: "c", title: "t", sql: "", revision: 0, object: { oid: 1, kind: "table", schema: "public", name: "t" } as CatalogObject });
  result = new Result("select 1", tab);
  Object.assign(result, { resultId: 7, columns: [{ name: "a", typeName: "text" }] });
  result.finish(Array.from({ length: 500 }, () => [{ short: "a", bytes: 9_999 }]), "more", 500, 1, true);
  tab.results = [result];
  tab.shown = result;
  vi.stubGlobal("fetch", (url: string, { signal }: { signal?: AbortSignal } = {}) => {
    const what = new URL(url, "http://localhost").pathname.split("/").at(-1)!;
    if (signal?.aborted) return Promise.reject(signal.reason);
    sent.push(what);
    return new Promise((resolve, reject) => {
      signal?.addEventListener("abort", () => reject(signal.reason));
      const text = { cancel: "", explain: '{"plan":""}', count: '{"count":1}', cell: '{"value":""}', cells: '{"values":[["long"]]}', exports: '{"key":"k"}', apply: "" }[what];
      answer[what] = async () => {
        resolve(new Response(text ?? '{"type":"tx","state":"auto"}\n'));
        await vi.advanceTimersByTimeAsync(50);
      };
    });
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** Loading can be stopped as soon as it is shown. */
const SHOWN = 400;
const later = (ms: number) => vi.advanceTimersByTimeAsync(ms);

function copyCell() {
  const selection = { range: { top: 0, bottom: 0, left: 0, right: 0 }, places: () => [0] };
  return copy({ of: { tab, result }, cells: new Cells({ tab, result }), selection } as unknown as GridState);
}

/** Everything that Postgres does for a tab. */
const works: Record<string, () => Promise<unknown>> = {
  run: () => tab.run("select 2"),
  table: () => tab.table!.load(),
  refine: () => tab.refine(result, result.refinement),
  explain: () => tab.explain("select 2", 0, true),
  rows: () => result.pages.fetch(500, 501),
  count: () => result.count(tab),
  cell: () => new Cells({ tab, result }).full(0, 0),
  cells: () => copyCell(),
  exports: () => prepare(tab, result, { format: "csv" }),
  "exports of a part": () => prepare(tab, result, { format: "csv" }, { part: { first: 0, rows: 1, added: 0, columns: [0] } }),
  apply: () => tab.table!.apply(),
};

for (const [name, begin] of Object.entries(works)) {
  test(`a stop whose answer is late does not reach what comes next: ${name}`, async () => {
    const first = result.count(tab);
    await later(SHOWN);
    const stop = tab.cancel();
    await later(50);
    await answer.count!();
    await first;
    const next = begin().catch(() => {});
    await later(1000);
    expect(sent).toEqual(["count", "cancel"]);
    await answer.cancel!();
    await stop;
    await later(1000);
    const what = name.split(" ")[0]!;
    expect(sent).toEqual(["count", "cancel", what]);
    await answer[what]!();
    if (name === "apply") await answer.table!();
    await next;
  });
}

test("a stop ends with the run that it was for", async () => {
  const first = tab.run("select 1");
  const stop = tab.cancel();
  await later(50);
  expect(tab.stopping).toBe(true);
  await answer.run!();
  await first;
  const next = tab.run("select 2");
  await later(50);
  expect([tab.running, tab.stopping]).toEqual([true, false]);
  await answer.cancel!();
  await stop;
  await later(1000);
  expect(sent).toEqual(["run", "cancel", "run"]);
  expect([tab.running, tab.stopping]).toEqual([true, false]);

  // It can be stopped itself, as often as that takes.
  const again = tab.cancel();
  await later(50);
  await answer.cancel!();
  await later(500);
  expect(sent).toEqual(["run", "cancel", "run", "cancel", "cancel"]);
  expect(tab.stopping).toBe(true);
  await answer.run!();
  await answer.cancel!();
  await Promise.all([next, again]);
  expect(tab.stopping).toBe(false);
});

for (const [name, begin] of Object.entries(works)) {
  test(`what is stopped before it was sent ends at once, and is never sent: ${name}`, async () => {
    const first = result.count(tab);
    await later(SHOWN);
    const stop = tab.cancel();
    await later(50);
    await answer.count!();
    await first;
    const ended = vi.fn();
    const next = begin().then(ended, ended);
    await later(50);
    expect(ended).not.toHaveBeenCalled();
    expect(tab.canStop).toBe(true);
    const again = tab.cancel();
    await later(50);
    // Also without the answer to the first stop.
    expect(ended).toHaveBeenCalled();
    const said = [ended.mock.calls[0]![0]?.message, tab.failure?.text, result.problem, tab.table!.failed?.message];
    expect(said).toContain(name === "cells" ? "Nothing was copied, because it was stopped." : "Cancelled before this statement ran.");
    expect([tab.running, tab.stopping, tab.canStop]).toEqual([false, false, false]);
    await answer.cancel!();
    await Promise.all([stop, next, again]);
    await later(1000);
    expect(sent).toEqual(["count", "cancel"]);
    // The result is as it was.
    expect(result.expired).toBe(false);
  });
}

test.each(["run", "refine"])("a %s that is stopped before it was sent counts as cancelled", async (name) => {
  const first = tab.run("select 1");
  const stop = tab.cancel();
  await later(50);
  await answer.run!();
  await first;
  void works[name]!();
  void tab.cancel();
  await later(50);
  expect([tab.running, tab.cancelled]).toEqual([false, true]);
  await answer.cancel!();
  await stop;
});

test("what begins while a stop goes on waits for its end", async () => {
  const first = result.count(tab);
  await later(SHOWN);
  const stop = tab.cancel();
  await later(50);
  const next = result.pages.fetch(500, 501);
  await answer.cancel!();
  await later(500);
  // It would wait in the server for the count, and get the last request that was meant for that.
  expect(sent).toEqual(["count", "cancel", "cancel"]);
  await answer.count!();
  await answer.cancel!();
  await Promise.all([first, stop]);
  await later(500);
  expect(sent).toEqual(["count", "cancel", "cancel", "rows"]);
  await answer.rows!();
  await next;
});

test("a stop ends the copy that waits, and not the next one", async () => {
  const first = result.count(tab);
  await later(SHOWN);
  const stopped = expect(copyCell()).rejects.toThrow("Nothing was copied, because it was stopped.");
  const stop = tab.cancel();
  await later(50);
  const next = copyCell();
  await answer.count!();
  await answer.cancel!();
  await Promise.all([first, stop, stopped]);
  await later(50);
  expect(sent).toEqual(["count", "cancel", "cells"]);
  await answer.cells!();
  await next;
});

test("what still waits for the answer to a stop is not sent when the tab is closed", async () => {
  const first = tab.run("select 1");
  const stop = tab.cancel();
  await later(50);
  await answer.run!();
  await first;
  const next = tab.run("delete from t");
  tab.leave();
  await answer.cancel!();
  await Promise.all([stop, next]);
  await later(1000);
  expect(sent).toEqual(["run", "cancel"]);
});

test("a stop that nobody answers does not keep the tab waiting for ever", async () => {
  const limit = new AbortController();
  const timeout = vi.spyOn(AbortSignal, "timeout").mockReturnValue(limit.signal);
  const first = tab.run("select 1");
  const stop = tab.cancel();
  const failed = expect(stop).rejects.toThrow("Rustgres is not answering.");
  await later(50);
  // The server itself waits for Postgres for 10 seconds.
  expect(timeout.mock.calls[0]![0]).toBeGreaterThan(10_000);
  await answer.run!();
  await first;
  const next = tab.run("select 2");
  await later(1000);
  expect(sent).toEqual(["run", "cancel"]);
  limit.abort(new DOMException("The operation timed out.", "TimeoutError"));
  await failed;
  await later(50);
  expect(sent).toEqual(["run", "cancel", "run"]);
  await answer.run!();
  await next;
});
