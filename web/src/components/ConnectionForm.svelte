<script lang="ts">
  import { tick } from "svelte";
  import { api, ApiFail, errorText, type Connection, type ConnectionFields } from "../lib/api";
  import { app, refreshConnections } from "../lib/app.svelte";

  import Brand from "./Brand.svelte";

  let { editing }: { editing: Connection | null } = $props();

  const COLORS = ["green", "amber", "red", "blue", "violet"];
  const DOCKER_HOST = "host.docker.internal";
  const LOCAL = ["localhost", "127.0.0.1", "::1"];

  // svelte-ignore state_referenced_locally
  let fields = $state<ConnectionFields>(
    editing
      ? { ...editing, password: null }
      : {
          name: "", host: "localhost", port: 5432, database: "", user: "postgres",
          password: "", sslMode: "prefer", caCert: null, readOnly: false, color: null, defaultSchema: null,
        },
  );
  let address = $state("");
  let addressError = $state("");
  let errors = $state<Partial<Record<"host" | "port" | "database" | "user", string>>>({});
  let failure = $state<ApiFail | null>(null);
  let success = $state("");
  let busy = $state(false);
  let form: HTMLFormElement;
  let first = $state<HTMLInputElement>();

  $effect(() => first?.focus());

  const refusedLocally = $derived(failure?.pg?.kind === "refused" && LOCAL.includes(fields.host.trim()));

  /** The server reads the address, which can take a while. Says whether it could be read. */
  let reading: Promise<boolean> | undefined;
  let turn = 0;

  function addressChanged() {
    addressError = "";
    turn++;
    reading = address.trim() ? readAddress(turn) : undefined;
  }

  async function readAddress(mine: number) {
    // Answers can overtake each other, and only the last address counts.
    try {
      const parsed = await api<ConnectionFields>("POST", "/connections/parse-url", { url: address });
      if (mine !== turn) return true;
      const { host, port, database, user, password, sslMode } = parsed;
      Object.assign(fields, { host, port, database, user, password: password ?? "", sslMode });
      errors = {};
      failure = null;
      return true;
    } catch (e) {
      if (mine !== turn) return true;
      addressError = errorText(e);
      return false;
    } finally {
      if (mine === turn) reading = undefined;
    }
  }

  /** Waits for the address, which may change meanwhile. If it is wrong, the form still holds the one before it. */
  async function addressIsRead() {
    let read = true;
    while (reading) read = await reading;
    if (!read) await focusProblem();
    return read;
  }

  async function focusProblem() {
    await tick();
    form.querySelector<HTMLElement>("[aria-invalid=true]")?.focus();
  }

  async function isComplete() {
    errors = {};
    if (!fields.host.trim()) errors.host = "Enter the host.";
    if (!(fields.port >= 1 && fields.port <= 65535)) errors.port = "Enter a port from 1 to 65535.";
    if (!fields.database.trim()) errors.database = "Enter the database.";
    if (!fields.user.trim()) errors.user = "Enter the user.";
    if (Object.keys(errors).length === 0) return true;
    await focusProblem();
    return false;
  }

  async function attempt(work: () => Promise<void>) {
    failure = null;
    success = "";
    if (busy) return;
    busy = true;
    try {
      if ((await addressIsRead()) && (await isComplete())) await work();
    } catch (e) {
      failure = e instanceof ApiFail ? e : new ApiFail(0, "unknown", errorText(e));
    } finally {
      busy = false;
    }
  }

  async function check() {
    const body = { ...fields, id: editing?.id };
    const { version } = await api<{ version: string }>("POST", "/connections/test", body);
    success = `Connected to Postgres ${version}`;
  }

  const save = () =>
    attempt(async () => {
      if (editing) {
        await api("PUT", `/connections/${editing.id}`, fields);
        await refreshConnections();
      } else {
        await check();
        const { id } = await api<Connection>("POST", "/connections", fields);
        await refreshConnections(id);
      }
      app.form = null;
    });

  function cancel(event: KeyboardEvent) {
    // What is written here must not get lost with an Escape that is meant for a dialog above it.
    if (app.settings || document.querySelector("dialog[open]")) return;
    if (event.key === "Escape" && app.connections.length) app.form = null;
  }
</script>

{#snippet text(label: string, key: "host" | "database" | "user")}
  <div class={["field", { wide: key === "host" }]}>
    <label for={key}>{label}</label>
    <input
      id={key}
      bind:value={fields[key]}
      autocomplete="off"
      autocapitalize="off"
      spellcheck="false"
      aria-invalid={!!errors[key]}
      aria-describedby="{key}-error"
    />
    <p id="{key}-error" class="error">{errors[key] ?? ""}</p>
  </div>
{/snippet}

<svelte:window onkeydown={cancel} />

<main>
  <form
    bind:this={form}
    novalidate
    onsubmit={(event) => {
      event.preventDefault();
      save();
    }}
  >
    <Brand size={40} />
    <h1>{editing ? "Edit connection" : "Connect to Postgres"}</h1>

    {#if !editing}
      <div class="field full">
        <label for="address">Address</label>
        <input
          id="address"
          bind:this={first}
          bind:value={address}
          oninput={addressChanged}
          placeholder="postgres://user:password@host:5432/database"
          autocomplete="off"
          spellcheck="false"
          aria-invalid={!!addressError}
          aria-describedby="address-help"
        />
        <p id="address-help" class={addressError ? "error" : "muted"}>
          {addressError || "Paste an address to fill in the form, or enter the details below."}
        </p>
      </div>
    {/if}

    {@render text("Host", "host")}
    <div class="field">
      <label for="port">Port</label>
      <input
        id="port"
        type="number"
        min="1"
        max="65535"
        bind:value={fields.port}
        aria-invalid={!!errors.port}
        aria-describedby="port-error"
      />
      <p id="port-error" class="error">{errors.port ?? ""}</p>
    </div>
    <div class="field full">{@render text("Database", "database")}</div>
    <div class="half">{@render text("User", "user")}</div>
    <div class="field half">
      <label for="db-password">Password</label>
      <input
        id="db-password"
        type="password"
        autocomplete="off"
        bind:value={() => fields.password ?? "", (value) => (fields.password = value)}
        aria-describedby="password-help"
      />
      <p id="password-help" class="muted">
        {editing?.hasPassword && fields.password === null ? "Leave empty to keep the saved password." : ""}
      </p>
    </div>
    <div class="field half">
      <label for="ssl">SSL mode</label>
      <select id="ssl" bind:value={fields.sslMode}>
        <option value="disable">disable</option>
        <option value="prefer">prefer</option>
        <option value="require">require</option>
        <option value="verify-full">verify-full</option>
      </select>
    </div>
    <div class="field half">
      <label for="name">Name</label>
      {#if editing}
        <input id="name" bind:this={first} bind:value={fields.name} autocomplete="off" />
      {:else}
        <input id="name" bind:value={fields.name} autocomplete="off" placeholder="Optional" />
      {/if}
    </div>
    <div class="field full">
      <label for="default-schema">Default schema</label>
      <input
        id="default-schema"
        bind:value={() => fields.defaultSchema ?? "", (value) => (fields.defaultSchema = value.trim() || null)}
        placeholder="Optional"
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        aria-describedby="default-schema-help"
      />
      <p id="default-schema-help" class="muted">Names without a schema are looked up here first, and the explorer opens it.</p>
    </div>
    {#if fields.sslMode === "verify-full"}
      <div class="field full">
        <label for="ca">CA certificate</label>
        <textarea
          id="ca"
          rows="4"
          bind:value={fields.caCert}
          placeholder="Optional PEM text. Public certificate authorities are trusted without it."
          spellcheck="false"
        ></textarea>
      </div>
    {/if}

    <fieldset class="full">
      <legend>Colour</legend>
      {#each [null, ...COLORS] as color (color)}
        <label class="choice" data-color={color}>
          <input type="radio" name="color" value={color} bind:group={fields.color} />
          {#if color}<span class="mark"></span>{/if}
          {color ? color[0]!.toUpperCase() + color.slice(1) : "None"}
        </label>
      {/each}
    </fieldset>

    <div class="full">
      <label class="choice">
        <input type="checkbox" bind:checked={fields.readOnly} aria-describedby="read-only-help" />
        Read-only
      </label>
      <p id="read-only-help" class="muted">
        Prevents accidental changes. It is not a security boundary, because SQL can turn it off. For real
        protection, use a database role that can only read.
      </p>
    </div>

    {#if editing}
      <p class="full muted">
        Any change but a new name or colour closes the connections of the open tabs. Statements that are
        running end first, and open transactions are rolled back.
      </p>
    {/if}

    {#if failure}
      <div class="full message" role="alert">
        <p class="error">{failure.message}</p>
        {#if failure.pg?.hint}<p>{failure.pg.hint}</p>{/if}
        {#if refusedLocally}
          <p>
            Here, {fields.host.trim()} means the Rustgres container itself. To reach Postgres on your
            computer, use {DOCKER_HOST}. On Linux, also start the container with
            <code>--add-host={DOCKER_HOST}:host-gateway</code>.
          </p>
          <button
            type="button"
            onclick={() => {
              fields.host = DOCKER_HOST;
              failure = null;
            }}>Use {DOCKER_HOST}</button
          >
        {/if}
      </div>
    {/if}

    <div class="full actions">
      <button type="button" disabled={busy} onclick={() => attempt(check)}>Test</button>
      <button class="primary" disabled={busy}>{editing ? "Save" : "Save and connect"}</button>
      {#if app.connections.length}
        <button type="button" class="quiet" onclick={() => (app.form = null)}>Cancel</button>
      {/if}
      <span role="status">{busy ? "Connecting…" : success}</span>
    </div>
  </form>
</main>

<style>
  main { height: 100%; overflow: auto; padding: 32px 16px; background: var(--bg); }
  form > :global(svg) { grid-column: 1 / -1; }
  form { display: grid; grid-template-columns: repeat(6, 1fr); gap: 12px; max-width: 560px; margin: 0 auto; }
  h1, .full { grid-column: 1 / -1; }
  .wide { grid-column: span 4; }
  .field { grid-column: span 2; }
  .field.wide { grid-column: span 4; }
  .full.field, .half { grid-column: span 3; }
  .full.field { grid-column: 1 / -1; }
  label { display: block; margin-bottom: 4px; font-weight: 500; }
  .muted, .error { font-size: 12px; }
  fieldset { display: flex; flex-wrap: wrap; gap: 4px 16px; margin: 0; padding: 0; border: 0; }
  legend { padding: 0; margin-bottom: 4px; }
  .choice { font-weight: 400; display: inline-flex; align-items: center; gap: 6px; min-height: 28px; margin: 0; cursor: pointer; }
  .mark { width: 10px; height: 10px; border-radius: 50%; background: var(--mark); }
  .message { display: grid; gap: 8px; justify-items: start; padding: 12px; border: 1px solid color-mix(in srgb, var(--danger) 30%, transparent); border-radius: 8px; background: var(--danger-soft); }
  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  code { font-family: var(--mono); font-size: 13px; }
</style>
