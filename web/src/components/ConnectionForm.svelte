<script lang="ts">
  import { tick } from "svelte";
  import { api, ApiFail, errorText, type Connection, type ConnectionFields } from "../lib/api";
  import { app, refreshConnections } from "../lib/app.svelte";
  import { catalog } from "../lib/catalog.svelte";
  import { load } from "../lib/load";
  import { confirmedKey, keyQuestion, knownKey, savedWay, sshBody, sshFields, sshProblems, ways, type Confirmed, type KeyQuestion, type SshProblems } from "../lib/ssh";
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
  let errors = $state<Partial<Record<"host" | "port" | "database" | "user" | "password", string>>>({});
  let failure = $state<ApiFail | null>(null);
  let success = $state("");
  /** What goes on, or nothing. Until it is over, nothing in the form may change. */
  let work = $state("");
  const busy = $derived(!!work);
  let form: HTMLFormElement;
  let first = $state<HTMLInputElement>();

  // svelte-ignore state_referenced_locally
  const saved = savedWay(editing?.ssh);
  /** Whether the database is reached through an SSH server. What was written about it stays when this is turned off. */
  let tunnel = $state(!!saved.length);
  /** In the order in which they are called. All but the last one are jump hosts. */
  let servers = $state(saved.length ? saved.map(sshFields) : [sshFields()]);
  /** What is wrong with each of them. */
  let sshErrors = $state<SshProblems[]>([]);
  /** The keys that were confirmed here, the last one first. */
  let confirmed = $state.raw<Confirmed[]>([]);
  /** The question whether a key is the right one, with what goes on after a yes. */
  let asked = $state.raw<{ key: KeyQuestion; error: ApiFail; again: () => void } | null>(null);
  let switched = $state<HTMLInputElement>();
  /** Counts up to download the fields once more. */
  let downloads = $state(0);
  const part = $derived.by(() => {
    void downloads;
    return tunnel ? load(() => import("./SshServers.svelte")) : null;
  });

  /** All that is sent about the connection. What is saved has to be the same that was tested. */
  const content = () => ({ ...fields, ssh: tunnel ? sshBody(servers, confirmed) : null });
  type Content = ReturnType<typeof content>;

  /** Aborted once the form is closed. What arrives later must not save anything. */
  const closed = new AbortController();
  $effect(() => () => closed.abort());

  async function call<T = void>(method: string, path: string, body: unknown): Promise<T> {
    const reply = await api<T>(method, path, body, { signal: closed.signal });
    closed.signal.throwIfAborted();
    return reply;
  }

  function close() {
    closed.abort();
    app.form = null;
  }

  /**
   * Keeps the choices as they are while something goes on, whether by mouse or by key, which clicks too. The
   * text fields are read-only then. With `disabled` or `inert`, the field that was used would lose the focus.
   */
  function keepChoices(event: Event) {
    const { type, target } = event;
    if (!busy) return;
    const isChoice = type === "click" ? target instanceof HTMLInputElement : target instanceof HTMLSelectElement;
    if (isChoice && !(event instanceof KeyboardEvent && event.key === "Tab")) event.preventDefault();
  }

  /** The files of private keys that are still being read. */
  let files: Promise<unknown> | undefined;

  $effect(() => first?.focus());

  /** What Rustgres itself connects to. */
  const near = $derived(tunnel ? servers[0]! : fields);
  const refusedLocally = $derived(failure?.pg?.kind === "refused" && LOCAL.includes(near.host.trim()));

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

  /** Waits for the address. If it is wrong, the form still holds the one before it. */
  async function addressIsRead() {
    const read = (await reading) ?? true;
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
    sshErrors = tunnel ? ways(servers).map((way, n) => sshProblems(way, saved, n < servers.length - 1 ? n + 1 : null)) : [];
    const sshIsWrong = sshErrors.some((problems) => Object.keys(problems).length);
    if (!Object.keys(errors).length && !sshIsWrong) return true;
    // These fields are downloaded, and until then nobody can see what is wrong with them.
    if (sshIsWrong && !form.querySelector("#ssh-host")) {
      throw new Error("Nothing was sent, because the fields of the SSH server are not loaded yet.");
    }
    await focusProblem();
    return false;
  }

  async function attempt(job: (content: Content) => Promise<void>) {
    if (busy) return;
    failure = null;
    success = "";
    work = "Connecting…";
    try {
      await files;
      if ((await addressIsRead()) && (await isComplete())) await job(content());
    } catch (e) {
      if (closed.signal.aborted) return;
      const error = e instanceof ApiFail ? e : new ApiFail(0, "unknown", errorText(e));
      const key = keyQuestion(error);
      // It is asked beside the fields. If they could not be downloaded, the message says enough.
      if (key && (await part?.then(() => true, () => false))) {
        asked = { key, error, again: () => void attempt(job) };
        return;
      }
      failure = error;
      await enterAgain(error);
    } finally {
      work = "";
    }
  }

  /** Marks the secrets that the server does not use for what was changed. */
  async function enterAgain({ body }: ApiFail) {
    const { enterAgain = [] } = (body ?? {}) as { enterAgain?: string[] };
    if (enterAgain.includes("password")) errors.password = "Enter the password again.";
    sshErrors = sshErrors.map((problems, n) => {
      const isAsked = enterAgain.includes(n < servers.length - 1 ? `jump${n + 1}` : "ssh");
      return isAsked ? { ...problems, secret: "Enter it again." } : problems;
    });
    if (enterAgain.length) await focusProblem();
  }

  function answer(yes: boolean) {
    const { key, error, again } = asked!;
    asked = null;
    if (!yes) return void (failure = error);
    confirmed = [{ key, way: servers.slice(0, key.jump ?? undefined).map(({ host, port }) => ({ host, port })) }, ...confirmed];
    again();
  }

  async function check(content: Content) {
    const { version } = await call<{ version: string }>("POST", "/connections/test", { ...content, id: editing?.id });
    const unsaved = editing && tunnel ? ways(servers).filter((way) => confirmedKey(way, confirmed)).length : 0;
    const keep = unsaved ? `. Save the connection to keep the new key${unsaved > 1 ? "s" : ""}.` : "";
    success = `Connected to Postgres ${version}${keep}`;
  }

  const save = () =>
    attempt(async (content) => {
      if (editing) {
        const change = () => call("PUT", `/connections/${editing.id}`, content);
        // Only a test can ask whether the key of an SSH server is the right one. The last one is known only if
        // all before it are.
        if (tunnel && !knownKey(servers, saved, confirmed)) await check(content);
        try {
          await change();
        } catch (e) {
          // Another window has saved another server since this form was opened.
          if (!(e instanceof ApiFail && e.code === "test_first")) throw e;
          await check(content);
          await change();
        }
        await refreshConnections();
        // What kept the schema tree from being read may be gone now.
        if (catalog.error && editing.id === app.connectionId) void catalog.refresh();
      } else {
        await check(content);
        const { id } = await call<Connection>("POST", "/connections", content);
        await refreshConnections(id);
      }
      // Another form may be open by now.
      if (!closed.signal.aborted) close();
    });

  function cancel(event: KeyboardEvent) {
    // What is written here must not get lost with an Escape that is meant for a dialog above it.
    if (app.settings || document.querySelector("dialog[open]")) return;
    if (event.key === "Escape" && app.connections.length) close();
  }
</script>

{#snippet text(label: string, key: "host" | "database" | "user")}
  <div class={["field", { wide: key === "host" }]}>
    <label for={key}>{label}</label>
    <input
      id={key}
      bind:value={fields[key]}
      readonly={busy}
      autocomplete="off"
      autocapitalize="off"
      spellcheck="false"
      aria-invalid={!!errors[key]}
      aria-describedby="{key}-error"
    />
    <p id="{key}-error" class={errors[key] ? "error" : "muted"}>
      {errors[key] ?? (key === "host" && tunnel ? "As seen from the SSH server. There, localhost means that server itself." : "")}
    </p>
  </div>
{/snippet}

<svelte:window onkeydown={cancel} />

<main>
  <form
    bind:this={form}
    class={{ busy }}
    novalidate
    onclickcapture={keepChoices}
    onmousedowncapture={keepChoices}
    onkeydowncapture={keepChoices}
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
          readonly={busy}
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
        readonly={busy}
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
        readonly={busy}
        aria-invalid={!!errors.password}
        aria-describedby="password-help"
      />
      <p id="password-help" class={errors.password ? "error" : "muted"}>
        {errors.password ?? (editing?.hasPassword && fields.password === null ? "Leave empty to keep the saved password." : "")}
      </p>
    </div>
    <div class="field half">
      <label for="ssl">SSL mode</label>
      <select id="ssl" bind:value={fields.sslMode} aria-disabled={busy}>
        <option value="disable">disable</option>
        <option value="prefer">prefer</option>
        <option value="require">require</option>
        <option value="verify-full">verify-full</option>
      </select>
    </div>
    <div class="field half">
      <label for="name">Name</label>
      {#if editing}
        <input id="name" bind:this={first} bind:value={fields.name} readonly={busy} autocomplete="off" />
      {:else}
        <input id="name" bind:value={fields.name} readonly={busy} autocomplete="off" placeholder="Optional" />
      {/if}
    </div>
    <div class="field full">
      <label for="default-schema">Default schema</label>
      <input
        id="default-schema"
        bind:value={() => fields.defaultSchema ?? "", (value) => (fields.defaultSchema = value.trim() || null)}
        readonly={busy}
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
          readonly={busy}
          placeholder="Optional PEM text. Public certificate authorities are trusted without it."
          spellcheck="false"
        ></textarea>
      </div>
    {/if}

    <div class="full">
      <label class="choice">
        <input type="checkbox" bind:this={switched} bind:checked={tunnel} aria-disabled={busy} aria-describedby="tunnel-help" />
        Connect through SSH
      </label>
      <p id="tunnel-help" class="muted">For a database that only an SSH server can reach.</p>
      {#if part}
        {#await part}
          <p class="muted">Loading…</p>
        {:then { default: SshServers }}
          <SshServers bind:servers bind:problems={sshErrors} {saved} {confirmed} {busy} reading={(work) => (files = Promise.all([files, work]))} />
        {:catch error}
          <div class="message" role="alert">
            <p class="error">{errorText(error)}</p>
            <button
              type="button"
              onclick={() => {
                downloads++;
                switched?.focus();
              }}>Try again</button
            >
          </div>
        {/await}
      {/if}
    </div>

    <fieldset class="full">
      <legend>Colour</legend>
      {#each [null, ...COLORS] as color (color)}
        <label class="choice" data-color={color}>
          <input type="radio" name="color" value={color} bind:group={fields.color} aria-disabled={busy} />
          {#if color}<span class="mark"></span>{/if}
          {color ? color[0]!.toUpperCase() + color.slice(1) : "None"}
        </label>
      {/each}
    </fieldset>

    <div class="full">
      <label class="choice">
        <input type="checkbox" bind:checked={fields.readOnly} aria-disabled={busy} aria-describedby="read-only-help" />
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
            Here, {near.host.trim()} means the Rustgres container itself. To reach {tunnel ? "an SSH server" : "Postgres"} on your
            computer, use {DOCKER_HOST}. On Linux, also start the container with
            <code>--add-host={DOCKER_HOST}:host-gateway</code>.
          </p>
          <button
            type="button"
            onclick={() => {
              near.host = DOCKER_HOST;
              failure = null;
            }}>Use {DOCKER_HOST}</button
          >
        {/if}
      </div>
    {/if}

    <div class="full actions">
      <button type="button" aria-disabled={busy} onclick={() => attempt(check)}>Test</button>
      <button class="primary" aria-disabled={busy}>{editing ? "Save" : "Save and connect"}</button>
      {#if app.connections.length}
        <button type="button" class="quiet" onclick={close}>Cancel</button>
      {/if}
      <span role="status">{work || success}</span>
    </div>
  </form>
  <!-- Not in the form, where Enter and every button would save the connection. -->
  {#if part && asked}
    {#await part then { KeyDialog }}<KeyDialog question={asked.key} {answer} />{/await}
  {/if}
</main>

<style>
  main { height: 100%; overflow: auto; padding: 32px 16px; background: var(--bg); }
  form > :global(svg) { grid-column: 1 / -1; }
  form { display: grid; grid-template-columns: repeat(6, 1fr); gap: 12px; max-width: 560px; margin: 0 auto; }
  /* Most answers come before this is seen. */
  .busy :global(:is(input, select, textarea)) { opacity: 0.6; cursor: default; transition: opacity 0s 0.3s; }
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
