<script lang="ts">
  import type { SavedSsh, ServerKey } from "../lib/api";
  import { keptSecrets, serverName, type SshFields, type SshProblems } from "../lib/ssh";

  interface Props {
    ssh: SshFields;
    /** The servers up to this one, in the order in which they are called. */
    way: SshFields[];
    /** Which jump host it is, or `null` for the SSH server behind them. */
    jump: number | null;
    /** The whole way as it is saved now. */
    saved: SavedSsh[];
    problems: SshProblems;
    /** The confirmed key of this server, if there is one. */
    confirmed: ServerKey | null;
    /** Whether something goes on, and nothing may change. */
    busy: boolean;
    /** Told about a file that is being read. */
    reading: (work: Promise<void>) => void;
    remove: (event: MouseEvent) => void;
  }
  let { ssh = $bindable(), way, jump, saved, problems, confirmed, busy, reading, remove }: Props = $props();

  /** Starts the ids of the fields. The number of a jump host changes when the one before it is removed. */
  const id = $derived(jump ? `jump${jump}` : "ssh");
  const name = $derived(serverName(jump).replace("the ", ""));
  const title = $derived(name[0]!.toUpperCase() + name.slice(1));
  /** Unlike the id it stays, or else two groups could be one for a moment. */
  const group = $props.id();

  /** Private keys are much smaller. */
  const LARGEST = 64 * 1024;

  let input = $state<HTMLInputElement>();
  let file = $state<{ name: string; problem?: string }>();

  const kept = $derived(keptSecrets(way, saved));
  const keepsPassphrase = $derived(!ssh.privateKey.trim() && !!kept?.hasPassphrase);

  async function read() {
    const [chosen] = input!.files ?? [];
    // The same file can then be chosen again.
    input!.value = "";
    if (!chosen) return;
    const { name } = chosen;
    if (chosen.size > LARGEST) {
      file = { name, problem: `${name} is too large for a private key.` };
      return;
    }
    try {
      ssh.privateKey = await chosen.text();
      file = { name };
    } catch {
      file = { name, problem: `${name} could not be read.` };
    }
  }
</script>

{#snippet text(label: string, key: "host" | "user", help: string)}
  <div class={["field", key]}>
    <label for="{id}-{key}">{label}</label>
    <input
      id="{id}-{key}"
      bind:value={ssh[key]}
      readonly={busy}
      autocomplete="off"
      autocapitalize="off"
      spellcheck="false"
      aria-invalid={!!problems[key]}
      aria-describedby="{id}-{key}-help"
    />
    <p id="{id}-{key}-help">{#if problems[key]}<span class="error">{problems[key]}</span>{" "}{/if}{help}</p>
  </div>
{/snippet}

<div class="ssh" role="group" aria-label={title}>
  {#if jump || way.length > 1}
    <div class="full title">
      <h2>{title}</h2>
      {#if jump}<button type="button" class="quiet" aria-label="Remove {name}" aria-disabled={busy} onclick={remove}>Remove</button>{/if}
    </div>
  {/if}
  {@render text("SSH host", "host", `As seen from ${way.length > 1 ? serverName(way.length - 1) : "the Rustgres container"}.`)}
  <div class="field">
    <label for="{id}-port">SSH port</label>
    <input
      id="{id}-port"
      type="number"
      min="1"
      max="65535"
      bind:value={ssh.port}
      readonly={busy}
      aria-invalid={!!problems.port}
      aria-describedby="{id}-port-help"
    />
    <p id="{id}-port-help" class="error">{problems.port ?? ""}</p>
  </div>
  {@render text("SSH user", "user", "")}
  <fieldset>
    <legend>Log in with</legend>
    <label class="choice"><input type="radio" name={group} value="key" bind:group={ssh.login} aria-disabled={busy} />Private key</label>
    <label class="choice"><input type="radio" name={group} value="password" bind:group={ssh.login} aria-disabled={busy} />Password</label>
  </fieldset>

  {#if ssh.login === "key"}
    <div class="full">
      <label for="{id}-key">Private key</label>
      <textarea
        id="{id}-key"
        rows="4"
        bind:value={ssh.privateKey}
        readonly={busy}
        oninput={() => (file = undefined)}
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        aria-invalid={!!(problems.secret || file?.problem)}
        aria-describedby="{id}-key-help {id}-key-file"
      ></textarea>
      <p id="{id}-key-help">
        {#if problems.secret}<span class="error">{problems.secret}</span>{/if}
        {kept ? "Leave it empty to keep the saved key." : "Paste the whole file. It is stored encrypted and never shown again."}
      </p>
      <div class="file">
        <input bind:this={input} type="file" hidden onchange={() => reading(read())} />
        <button type="button" aria-disabled={busy} onclick={() => input!.click()}>Read from a file…</button>
        <span id="{id}-key-file" class={{ error: file?.problem }} aria-live="polite">{file ? (file.problem ?? `Read from ${file.name}.`) : ""}</span>
      </div>
    </div>
    <div class="full">
      <label for="{id}-passphrase">Passphrase</label>
      <input id="{id}-passphrase" type="password" autocomplete="off" readonly={busy} bind:value={ssh.passphrase} aria-describedby="{id}-passphrase-help" />
      <p id="{id}-passphrase-help">
        {keepsPassphrase ? "Leave it empty to keep the saved one." : "Only for a key that is encrypted."}
      </p>
    </div>
  {:else}
    <div class="full">
      <label for="{id}-password">SSH password</label>
      <input
        id="{id}-password"
        type="password"
        autocomplete="off"
        bind:value={ssh.password}
        readonly={busy}
        aria-invalid={!!problems.secret}
        aria-describedby="{id}-password-help"
      />
      <p id="{id}-password-help">
        {#if problems.secret}<span class="error">{problems.secret}</span>{/if}
        {kept ? "Leave it empty to keep the saved password." : ""}
      </p>
    </div>
  {/if}

  {#if confirmed}
    <p class="full">Confirmed key of the server: <code>{confirmed.kind} {confirmed.fingerprint}</code></p>
  {/if}
</div>

<style>
  .ssh { display: grid; grid-template-columns: repeat(6, 1fr); gap: 12px; margin-top: 8px; padding: 12px; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); }
  .field { grid-column: span 2; }
  .host { grid-column: span 4; }
  .user, fieldset { grid-column: span 3; }
  .full { grid-column: 1 / -1; min-width: 0; }
  .title { display: flex; align-items: center; justify-content: space-between; gap: 8px; min-height: var(--control); }
  h2 { font-size: 14px; }
  label { display: block; margin-bottom: 4px; font-weight: 500; }
  p { color: var(--muted); font-size: 12px; overflow-wrap: anywhere; }
  .error { color: var(--danger-text); }
  /* Covered for those who look at the screen only. A screen reader still reads the key as text. */
  textarea { -webkit-text-security: disc; font-family: var(--mono); font-size: 12px; resize: vertical; }
  fieldset { display: flex; flex-wrap: wrap; align-content: start; gap: 0 16px; margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: 4px; padding: 0; font-weight: 500; }
  .choice { display: inline-flex; align-items: center; gap: 6px; min-height: var(--control); margin: 0; font-weight: 400; cursor: pointer; }
  .file { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-top: 8px; font-size: 12px; overflow-wrap: anywhere; }
  code { font: 12px/1.5 var(--mono); }
</style>
