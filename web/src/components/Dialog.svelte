<script lang="ts">
  import type { Question } from "../lib/app.svelte";

  let { question }: { question: Question } = $props();
  let dialog: HTMLDialogElement;
  let option = $state(false);

  $effect(() => dialog.showModal());
</script>

<dialog
  bind:this={dialog}
  aria-labelledby="question-title"
  aria-describedby="question-text"
  oncancel={(event) => {
    event.preventDefault();
    question.answer(false, false);
  }}
>
  <h2 id="question-title">{question.title}</h2>
  <p id="question-text">{question.text}</p>
  <!-- Focusable, so that the keyboard can scroll it. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  {#if question.sql}<pre tabindex="0" aria-label="SQL to run">{question.sql}</pre>{/if}
  {#if question.option}<label><input type="checkbox" bind:checked={option} />{question.option}</label>{/if}
  <div>
    <!-- The safe answer has the focus. -->
    <!-- svelte-ignore a11y_autofocus -->
    <button autofocus onclick={() => question.answer(false, false)}>Cancel</button>
    <button class="danger" onclick={() => question.answer(true, option)}>{question.confirm}</button>
  </div>
</dialog>

<style>
  dialog { width: min(460px, 92vw); padding: 20px; overflow-wrap: anywhere; }
  p { margin: 6px 0 0; color: var(--muted); }
  pre { max-height: 200px; margin: 14px 0 0; padding: 10px 12px; overflow: auto; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); font: 12px/1.6 var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; }
  label { display: flex; align-items: center; gap: 8px; margin-top: 14px; }
  div { display: flex; justify-content: flex-end; gap: 8px; margin-top: 20px; }
</style>
