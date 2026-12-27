# Export formats, step 1: the page

**Goal:** Choose one of seven formats in a small panel, and always learn whether the file is whole.

**Architecture:** `lib/export.ts` has the server check an export, starts the download and asks for its end. The commands and the panel all go through it. `ExportPanel.svelte` and `lib/export-notes.ts`, which knows what a format lacks, are downloaded when the panel is first opened.

**Tech stack:** as before. No new dependency.

**Spec:** [2026-12-24-export-formats-design.md](../specs/2026-12-24-export-formats-design.md). The server is [done](2026-12-24-export-formats-1-text.md). Only two things change there: what was kept for the page of 0.2 goes, and a query that is refused for reading again is not told about sorting.

## Cases that would hurt a user

| Case | What happens |
|---|---|
| A failure after the browser saved a part | The page always asks for the end. The message names the file and the reason, and asks to delete the file. It names the file as the browser saved it, and stays until it is dismissed, whatever else goes wrong |
| Nobody can say how it ended: Rustgres restarted, or a proxy gave up waiting | The page asks again. If no answer comes, it says that the file may be incomplete, and never stays silent |
| A query that was stopped, or failed on the way | Its rows on the screen are only a part, and the panel and the commands say so with the reason. The same holds for every state that is not known to be complete |
| An expired result | No download starts. The panel offers to read the rows again, and the loaded rows with their number. Without a first row it offers no loaded rows, where 0.2 saved a file without rows |
| Stop, while the server checks or the browser waits | While it checks, the request is dropped and no download starts, even if the answer was on its way. Later the server ends it and says so |
| Reading again brings something new to say, such as a lower row limit | The panel stays and shows it. The file is saved only when it is asked for once more |
| Two exports at once | One for each tab. The page asks for the end at intervals, because a waiting request would take one more of the six connections of the browser, and Stop would have to wait | A tab cannot start a second one. Each message names its file |
| A tab closed meanwhile | Closing asks first, because the file would be incomplete. So does the browser when the page is closed |
| A refused script | The panel says why as soon as the format is chosen, with the way out. The server decides, and its answer takes the place of the note. The choices stay |
| A late answer after the user went on | Who closed the panel gets no download. The panel opens, for a command as for the button, only if no key was pressed and nothing was clicked until its code was there. Otherwise a message says it |
| The login ends | The panel closes, so that it does not lie over the login page |

## Decisions

- **"Export…" replaces "CSV" and "JSON" above the grid,** as the owner decided. The palette keeps a command for each.
- **Rows above 64 MB that only the browser holds** are not sent, because the server would hang up in the middle. The message says to read them with a single `SELECT`.
- **The way of 0.2 to export is gone from the server.** A page of 0.2 that is still open after an update gets no file, and says "The export was not found." until it is loaded again.
- **XLSX is not mentioned** in the formula option before step 3 brings it.
- **The option promises only what it does:** it looks at the start of a value.
- **The panel says what the row limit in Settings cut off.** Such a file is complete as a result, but not as a table.
- **Hidden and moved columns** do not exist yet, so nothing is said about them.
- **The last format is kept in the browser,** as the theme and the connection are. The formula option, the schema and the table are not kept.

## Interfaces

```ts
// lib/export.ts, part of the first load
export type Format = "csv" | "tsv" | "json" | "jsonl" | "markdown" | "insert" | "copy";
export interface Choice { format: Format; table?: { schema: string; name: string }; harmlessFormulas?: boolean }
/** Has the server check an export. What it returns saves the file, and tells when that did not end well. */
export function prepare(tab: Tab, result: Result, choice: Choice, signal?: AbortSignal): Promise<() => Promise<void>>;
/** What a file would lack because Postgres does not hold the result any more, or `null`. */
export function incomplete(result: Result): { text: string; rows: number; again: boolean } | null;
/** CSV and JSON at once, without the panel. */
export function exportResult(tab: Tab, format: Format): Promise<void>;

// lib/export-notes.ts, part of the panel
export function notes(format: Format, result: Result, staged: number): string[];
export function refusal(format: Format, result: Result): string | null;

// lib/app.svelte.ts
exportPanel: null as null | { tab: Tab; result: Result; format?: Format };
// lib/tab.svelte.ts, called by `cancel` and by closing the tab
stopExport?: () => void;
// lib/result.svelte.ts, sent back as they came
styles: Styles | undefined;
```

## Tasks

- [x] **1. The two requests** (`lib/export.ts`, `api.ts`, `result.svelte.ts`, `tab.svelte.ts`, `tabs.svelte.ts`; `lib/export.test.ts`). CSV and JSON use the new routes.
- [x] **2. What a file lacks** (`lib/export-notes.ts` and its test).
- [x] **3. The panel** (`ExportPanel.svelte`, `App.svelte`, `ResultActions.svelte`, `commands.ts`; `e2e/export.spec.ts`). Radio buttons for the format, so the arrow keys choose and Enter exports. `Results.svelte`, `TableView.svelte` and `menus.ts`, which other branches change, stay as they are.
- [x] **4. Accessibility** (`e2e/a11y.spec.ts`): the panel with a query, with a refused script, and with an expired result, in both themes.
- [x] **5. Documents:** `README.md`, `docs/ARCHITECTURE.md`.
- [ ] **6. Checks:** `npm run check`, `npm test`, `npm run build`, the first load, then the browser tests against the server. Break each rule above on purpose, and see a test notice it.
