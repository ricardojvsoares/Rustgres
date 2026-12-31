<script lang="ts" module>
  // Downloaded together with the fields.
  export { default as KeyDialog } from "./KeyDialog.svelte";
</script>

<script lang="ts">
  import { tick } from "svelte";
  import type { SavedSsh } from "../lib/api";
  import { doubleClicks } from "../lib/clicks";
  import { ignoreHeldKey } from "../lib/dialog";
  import { knownKey, sshFields, ways, type Confirmed, type SshFields as Fields, type SshProblems } from "../lib/ssh";
  import SshFields from "./SshFields.svelte";

  interface Props {
    /** In the order in which they are called. All but the last one are jump hosts. */
    servers: Fields[];
    problems: SshProblems[];
    /** What is saved now, in the same order. */
    saved: SavedSsh[];
    confirmed: Confirmed[];
    /** Whether something goes on, and nothing may change. */
    busy: boolean;
    /** Told about a file that is being read. */
    reading: (work: Promise<void>) => void;
  }
  let { servers = $bindable(), problems = $bindable(), saved, confirmed, busy, reading }: Props = $props();

  /** The server takes no more. */
  const JUMPS = 2;

  let list: HTMLElement;
  let add = $state<HTMLButtonElement>();
  /** The next server moves to the place of the one that was removed. */
  const clicks = doubleClicks();

  /** The new one is the last before the SSH server, so the others are still reached as before. */
  async function insert() {
    if (busy) return;
    // The focus moves on, to where a key that is still held would send the form.
    ignoreHeldKey();
    const n = servers.length - 1;
    servers.splice(n, 0, sshFields());
    problems = [];
    await tick();
    list.querySelector<HTMLElement>(`#jump${n + 1}-host`)?.focus();
  }

  async function remove(n: number, event: MouseEvent) {
    if (busy || clicks.isSecond(event)) return;
    clicks.begin(event);
    ignoreHeldKey();
    servers.splice(n, 1);
    problems = [];
    await tick();
    add?.focus();
  }
</script>

<div bind:this={list}>
  {#each ways(servers) as way, n (way.at(-1))}
    <SshFields
      bind:ssh={servers[n]!}
      {way}
      jump={n < servers.length - 1 ? n + 1 : null}
      {saved}
      problems={problems[n] ?? {}}
      confirmed={knownKey(way, saved, confirmed)}
      {busy}
      {reading}
      remove={(event) => remove(n, event)}
    />
  {/each}
  {#if servers.length <= JUMPS}
    <p>
      <button bind:this={add} type="button" aria-disabled={busy} aria-describedby="jump-help" onclick={insert}>Add a jump host</button>
      <span id="jump-help">For an SSH server that only another one can reach.</span>
    </p>
  {/if}
</div>

<style>
  p { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-top: 8px; color: var(--muted); font-size: 12px; }
</style>
