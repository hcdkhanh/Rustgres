<script lang="ts">
  import { closing } from "../lib/dialog";
  import type { KeyQuestion } from "../lib/ssh";

  let { question, answer }: { question: KeyQuestion; answer: (yes: boolean) => void } = $props();
  let dialog: HTMLDialogElement;
  let yes = false;
  const { close, events } = closing(() => dialog, () => answer(yes));

  const server = $derived(`${question.host}:${question.port}`);

  function confirm() {
    yes = true;
    close();
  }

  $effect(() => dialog.showModal());
</script>

<dialog bind:this={dialog} aria-labelledby="key-title" aria-describedby="key-text" {...events}>
  {#if question.previous}
    <h2 id="key-title">The key of the SSH server has changed</h2>
    <p id="key-text">
      {server} shows another key than the one you confirmed. The server may have been set up again, but
      somebody else may be answering in its place to get your login. No login was sent. Do not use the new
      key before you know why it changed.
    </p>
    <dl>
      <dt>Confirmed before</dt>
      <dd>{question.previous.kind} {question.previous.fingerprint}</dd>
      <dt>Shown now</dt>
      <dd>{question.kind} {question.fingerprint}</dd>
    </dl>
  {:else}
    <h2 id="key-title">Is this the right SSH server?</h2>
    <p id="key-text">
      Nobody has confirmed the key of {server} yet. No login was sent. Trust the key only if it is the one
      of your server.
    </p>
    <dl>
      <dt>Key of {server}</dt>
      <dd>{question.kind} {question.fingerprint}</dd>
    </dl>
  {/if}
  <p>To compare, run this on the server. It must print the same fingerprint:</p>
  <pre>ssh-keygen -lf /etc/ssh/ssh_host_{question.kind.toLowerCase()}_key.pub</pre>
  <div>
    <!-- The safe answer has the focus. -->
    <!-- svelte-ignore a11y_autofocus -->
    <button autofocus onclick={close}>Cancel</button>
    <button class={question.previous ? "danger" : "primary"} onclick={confirm}>
      {question.previous ? "Use the new key" : "Trust this key"}
    </button>
  </div>
</dialog>

<style>
  dialog { width: min(520px, 92vw); padding: 20px; overflow-wrap: anywhere; }
  p { margin: 6px 0 0; color: var(--muted); }
  dl { margin: 14px 0; padding: 10px 12px; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); }
  dt { color: var(--muted); font-size: 12px; }
  dd { margin: 0; font: 12px/1.6 var(--mono); }
  dd + dt { margin-top: 8px; }
  pre { margin: 6px 0 0; font: 12px/1.6 var(--mono); white-space: pre-wrap; }
  div { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; margin-top: 20px; }
</style>
