<script lang="ts">
  import { flushSync } from "svelte";
  import { ApiFail, errorText } from "../lib/api";
  import { app, report } from "../lib/app.svelte";
  import { closing, ignoreHeldKey } from "../lib/dialog";
  import { incomplete, prepare, type Choice, type Format } from "../lib/export";
  import { canHoldFormulas, FORMATS, isScript, notes, refusal } from "../lib/export-notes";
  import type { Result } from "../lib/result.svelte";
  import type { Tab } from "../lib/tab.svelte";

  let props: { tab: Tab; result: Result; format?: Format } = $props();

  const uid = $props.id();
  const LAST = "export-format";
  const last = localStorage.getItem(LAST);
  // svelte-ignore state_referenced_locally
  const { tab } = props;

  // svelte-ignore state_referenced_locally
  let result = $state.raw(props.result);
  // svelte-ignore state_referenced_locally
  let format = $state<Format>(props.format ?? FORMATS.find(({ value }) => value === last)?.value ?? "csv");
  // For a query these start empty, because a guess could write to the wrong table.
  let schema = $state(tab.table?.object.schema ?? "");
  let table = $state(tab.table?.object.name ?? "");
  let harmlessFormulas = $state(false);
  /** What goes on, or nothing. */
  let work = $state<"" | "reading" | "checking">("");
  let error = $state("");
  /** Whether the rows were read again, and the file lacks something that was not said before. */
  let look = $state(false);
  /** Whether the table was left empty. */
  let nameless = $state(false);

  let dialog: HTMLDialogElement;
  let schemaField = $state<HTMLInputElement>();
  let tableField = $state<HTMLInputElement>();

  /** Aborted once the panel is closed. What arrives later must not start a download. */
  const closed = new AbortController();
  const { close, events } = closing(() => dialog, () => {
    closed.abort();
    if (work === "reading") report(tab.cancel());
    app.exportPanel = null;
    focusRows();
  });

  /**
   * Gives the focus to the rows when closing left it nowhere: rows that were read again have a new grid, and
   * "Export…" cannot be used while a query runs or a file is written.
   */
  function focusRows() {
    const now = document.activeElement;
    if (!now || now === document.body || now.matches(":disabled") || dialog?.contains(now)) tab.shown?.grid?.focus();
  }

  $effect(() => {
    dialog.showModal();
    dialog.querySelector<HTMLInputElement>("input:checked")!.focus();
    // It also goes away when the login ends.
    return () => closed.abort();
  });

  const about = $derived(FORMATS.find(({ value }) => value === format)!.about);
  const missing = $derived(incomplete(result));
  const lacks = $derived(notes(format, result, tab.table?.count ?? 0));
  const refused = $derived(refusal(format, result));
  /** All that the user can read about what the file lacks. */
  const said = $derived([missing?.text, refused, ...lacks].filter(Boolean));
  const rows = $derived(result.total === undefined ? "All rows" : result.total === 1 ? "1 row" : `${result.total.toLocaleString("en")} rows`);
  const loaded = $derived(missing?.rows === 1 ? "the loaded row" : `the ${missing?.rows.toLocaleString("en")} loaded rows`);

  function choice(): Choice {
    if (isScript(format)) return { format, table: { schema, name: table } };
    return canHoldFormulas(format) && harmlessFormulas ? { format, harmlessFormulas } : { format };
  }

  /** Has Postgres read the rows once more. Returns whether they are there. */
  async function readAgain(): Promise<boolean> {
    const before = tab.shown;
    const { failure } = tab;
    result.problem = null;
    if (tab.table) await tab.table.reload();
    else await tab.refine(result, result.refinement);
    if (tab.shown?.end && tab.shown !== before) {
      result = tab.shown;
      return true;
    }
    // A failure from before is not the reason.
    const problem = result.problem ?? (tab.failure === failure ? null : tab.failure?.text);
    // It is said here, so not behind the panel as well.
    result.problem = null;
    if (problem) throw new Error(problem);
    // The user keeps the changes that are not applied.
    return false;
  }

  async function start(again: boolean) {
    if (work) return;
    error = "";
    look = false;
    nameless = isScript(format) && !(schema && table);
    if (nameless) return (schema ? tableField : schemaField)?.focus();
    try {
      if (again) {
        const before = said;
        work = "reading";
        if (!(await readAgain()) || closed.signal.aborted) return;
        if (said.some((text) => !before.includes(text))) {
          // A key that is still held was not meant for what is said now.
          ignoreHeldKey();
          look = true;
          return;
        }
      }
      work = "checking";
      const save = await prepare(tab, result, choice(), closed.signal);
      if (closed.signal.aborted) return;
      localStorage.setItem(LAST, format);
      close();
      report(save());
      // Only now "Export…" is disabled.
      flushSync();
      focusRows();
    } catch (e) {
      // That the result is closed is said with what can be done about it.
      if (!(e instanceof ApiFail && e.code === "expired")) error = errorText(e);
    } finally {
      work = "";
    }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="{uid}-title" {...events}>
  <form
    novalidate
    onsubmit={(event) => {
      event.preventDefault();
      void start(!!missing?.again);
    }}
  >
    <h2 id="{uid}-title">Export {tab.table?.object.name ?? tab.title}</h2>
    <fieldset aria-describedby="{uid}-about">
      <legend>Format</legend>
      <div class="formats">
        {#each FORMATS as { value, name } (value)}
          <label><input type="radio" name="{uid}-format" {value} bind:group={format} onchange={() => (error = "")} />{name}</label>
        {/each}
      </div>
    </fieldset>
    <p id="{uid}-about" class="muted" aria-live="polite">{about}</p>

    {#if isScript(format)}
      <div class="two">
        <div>
          <label for="{uid}-schema">Schema</label>
          <input id="{uid}-schema" bind:this={schemaField} bind:value={schema} autocomplete="off" spellcheck="false" aria-invalid={nameless && !schema} aria-describedby="{uid}-nameless" />
        </div>
        <div>
          <label for="{uid}-table">Table</label>
          <input id="{uid}-table" bind:this={tableField} bind:value={table} autocomplete="off" spellcheck="false" aria-invalid={nameless && !table} aria-describedby="{uid}-nameless" />
        </div>
        <p id="{uid}-nameless" class={nameless && !(schema && table) ? "error" : "muted"}>
          {nameless && !(schema && table) ? "Enter the schema and the table that the script writes to." : "The script writes to this table. Upper and lower case count."}
        </p>
      </div>
    {:else if canHoldFormulas(format)}
      <div class="option">
        <input id="{uid}-formulas" type="checkbox" bind:checked={harmlessFormulas} aria-describedby="{uid}-formulas-help" />
        <div>
          <label for="{uid}-formulas">Make formulas harmless</label>
          <p id="{uid}-formulas-help" class="muted">
            Puts ' before texts that start like a formula of a spreadsheet. This changes the data, so do not import the file again.
          </p>
        </div>
      </div>
    {/if}

    <div class="notes" aria-live="polite">
      {#if missing}
        <p class="warning">{missing.text}</p>
        {#if missing.again}<p>Reading the rows again runs the query once more, so they can differ from those on the screen.</p>{/if}
      {:else}
        <p>{rows}</p>
      {/if}
      {#each lacks as note (note)}<p>{note}</p>{/each}
      {#if refused && !error}<p class="warning">{refused}</p>{/if}
    </div>
    {#if error}<p class="error" role="alert">{error}</p>{/if}

    <div class="actions">
      <span class="muted" role="status">{work === "reading" ? "Reading the rows again…" : work === "checking" ? "Asking the server…" : look ? "The rows were read again. Look at what is new above, then export them." : ""}</span>
      <button type="button" onclick={close}>Cancel</button>
      {#if missing?.again && missing.rows}
        <button type="button" onclick={() => start(false)}>Export {loaded}</button>
      {/if}
      <button class="primary">
        {!missing ? "Export" : missing.again ? "Read again and export" : `Export ${loaded}`}
      </button>
    </div>
  </form>
</dialog>

<style>
  dialog { width: min(540px, 92vw); padding: 20px; overflow-wrap: anywhere; }
  form { display: grid; gap: 14px; }
  fieldset { min-width: 0; margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: 6px; padding: 0; font-weight: 500; }
  .formats { display: grid; grid-template-columns: repeat(auto-fill, minmax(110px, 1fr)); gap: 6px; }
  .formats label { display: flex; align-items: center; gap: 8px; min-height: var(--control); padding: 0 10px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--bg); cursor: pointer; }
  .formats label:has(:checked) { border-color: var(--accent); background: var(--selected); color: var(--on-selected); }
  .two { display: grid; grid-template-columns: 1fr 1fr; gap: 6px 12px; }
  .two label { display: block; margin-bottom: 4px; font-weight: 500; }
  .two p { grid-column: 1 / -1; }
  .option { display: flex; gap: 8px; }
  .option input { flex: none; margin-top: 2px; }
  .notes { display: grid; gap: 6px; }
  .warning { color: var(--warning-text); }
  .actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 8px; }
  .actions span { flex: 1; }
</style>
