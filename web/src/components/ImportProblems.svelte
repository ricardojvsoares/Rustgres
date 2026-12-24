<script lang="ts">
  import type { Problem } from "../lib/import/transfer";

  let { problems, label }: { problems: Problem[]; label: string } = $props();

  const number = (value: number) => value.toLocaleString("en");
</script>

<!-- Focusable, so that the keyboard can scroll it. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div role="region" aria-label={label} tabindex="0">
  <table>
    <thead><tr><th class="number">Row</th><th class="number">Line</th><th>Column</th><th>Problem</th></tr></thead>
    <tbody>
      {#each problems as problem, i (i)}
        <tr>
          <td class="number">{number(problem.row)}</td>
          <td class="number">{number(problem.line)}</td>
          <td class={["name", { muted: problem.column === null }]}>{problem.column ?? "whole row"}</td>
          <td class="what">{problem.message}</td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  div { max-height: 100%; min-width: 0; overflow: auto; border: 1px solid var(--border); border-radius: 8px; background: var(--bg); }
  table { width: 100%; border-collapse: collapse; font-size: 12px; }
  th { position: sticky; top: 0; padding: 6px 12px; border-bottom: 1px solid var(--border); background: var(--surface); color: var(--muted); font-weight: 500; text-align: left; }
  td { padding: 5px 12px; border-top: 1px solid var(--border); vertical-align: top; }
  tr:first-child td { border-top: 0; }
  .number { width: 1%; text-align: right; }
  .name { width: 1%; min-width: 90px; max-width: 220px; overflow-wrap: anywhere; font-family: var(--mono); }
  .name.muted { font-family: inherit; }
  .what { overflow-wrap: anywhere; }
</style>
