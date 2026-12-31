<script lang="ts">
  import { app } from "../lib/app.svelte";
  import Icon from "./Icon.svelte";

  /** For a failure that only the form can end: the SSH server has another key than the confirmed one. */
  let { id }: { id: string | null } = $props();
  const connection = $derived(app.connections.find((one) => one.id === id));
</script>

<p>In the settings of the connection, choose Test to compare its new key with the old one.</p>
{#if connection}
  <button onclick={() => (app.form = connection)}><Icon name="edit" />Edit connection</button>
{/if}

<style>
  p { color: var(--text); }
  button { margin-top: 8px; color: var(--text); font: 500 13px/1.5 var(--sans); }
</style>
