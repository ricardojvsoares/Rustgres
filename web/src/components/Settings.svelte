<script lang="ts">
  import { app, setTheme, type Category, type Theme } from "../lib/app.svelte";
  import { shortcuts } from "../lib/commands";
  import { closing } from "../lib/dialog";
  import type { IconName } from "../lib/icons";
  import { resetLayout } from "../lib/layout.svelte";
  import { DEFAULTS, FONT_SIZES, isValid, NULL_LENGTH, type Preferences } from "../lib/options";
  import { prefer, preferences } from "../lib/preferences.svelte";
  import { shortcutText } from "../lib/shortcut";
  import Icon from "./Icon.svelte";
  import Tabs from "./Tabs.svelte";

  const uid = $props.id();
  let dialog: HTMLDialogElement;
  const { close, events } = closing(() => dialog, () => (app.settings = null));
  $effect(() => dialog.showModal());

  const CATEGORIES: { value: Category; label: string; icon: IconName }[] = [
    { value: "general", label: "General", icon: "settings" },
    { value: "editor", label: "Editor", icon: "code" },
    { value: "execution", label: "Execution", icon: "play" },
    { value: "results", label: "Results", icon: "table" },
    { value: "connections", label: "Connections", icon: "plug" },
    { value: "shortcuts", label: "Shortcuts", icon: "keyboard" },
  ];
  const icons = Object.fromEntries(CATEGORIES.map(({ value, icon }) => [value, icon])) as Record<Category, IconName>;
  const category = $derived(app.settings ?? "general");

  /** The choices on each page, for its button that restores them. */
  const ON_PAGE: Partial<Record<Category, (keyof Preferences)[]>> = {
    general: ["density", "startup", "groupTables"],
    editor: ["fontSize", "font", "tabSize", "wrap", "autocomplete", "keywordCase"],
    execution: ["rowLimit", "timeout", "autocommit", "confirmRisky"],
    results: ["pageSize", "nullText", "booleans", "groupDigits"],
    connections: ["reconnect"],
  };

  function restore() {
    prefer(Object.fromEntries((ON_PAGE[category] ?? []).map((name) => [name, DEFAULTS[name]])));
    if (category === "general") setTheme("light");
    invalid = {};
  }

  /** Fields that hold something that cannot be used. The last good value stays in effect. */
  let invalid = $state<Partial<Record<keyof Preferences, boolean>>>({});
  function set(name: keyof Preferences, value: unknown) {
    invalid[name] = !isValid(name, value);
    if (!invalid[name]) prefer({ [name]: value });
  }

  /** The offered values, with the one in use if it is another. */
  const withCurrent = (values: number[], now: number) => (values.includes(now) ? values : [...values, now]);
  const limits = $derived(withCurrent([0, 100, 500, 1000, 10_000, 100_000], preferences.rowLimit));

  function edit(id: string) {
    const connection = app.connections.find((c) => c.id === id)!;
    close();
    app.form = connection;
  }
</script>

{#snippet choice(name: keyof Preferences, label: string, options: [value: string | number, text: string][], help = "")}
  <div class="row">
    <div>
      <label for="{uid}-{name}">{label}</label>
      {#if help}<p id="{uid}-{name}-help" class="muted">{help}</p>{/if}
    </div>
    <select
      id="{uid}-{name}"
      aria-describedby={help ? `${uid}-${name}-help` : undefined}
      value={String(preferences[name])}
      onchange={(event) => set(name, options.find(([value]) => String(value) === event.currentTarget.value)![0])}
    >
      {#each options as [value, text] (value)}<option value={String(value)}>{text}</option>{/each}
    </select>
  </div>
{/snippet}

{#snippet number(name: "fontSize" | "timeout", label: string, unit: string, least: number, most: number, help = "")}
  <div class="row">
    <div>
      <label for="{uid}-{name}">{label}</label>
      <p id="{uid}-{name}-help" class={invalid[name] ? "error" : "muted"}>
        {invalid[name] ? `Enter a whole number from ${least} to ${most.toLocaleString("en")}.` : help}
      </p>
    </div>
    <span class="unit">
      <input
        id="{uid}-{name}"
        type="number"
        min={least}
        max={most}
        value={preferences[name]}
        aria-invalid={!!invalid[name]}
        aria-describedby="{uid}-{name}-help"
        oninput={(event) => set(name, event.currentTarget.valueAsNumber)}
      />
      {unit}
    </span>
  </div>
{/snippet}

{#snippet toggle(name: keyof Preferences, label: string, help: string)}
  <div class="row">
    <div>
      <label for="{uid}-{name}">{label}</label>
      <p id="{uid}-{name}-help" class="muted">{help}</p>
    </div>
    <input
      id="{uid}-{name}"
      class="switch"
      type="checkbox"
      aria-describedby="{uid}-{name}-help"
      checked={preferences[name] as boolean}
      onchange={(event) => set(name, event.currentTarget.checked)}
    />
  </div>
{/snippet}

{#snippet radios(legend: string, name: string, now: string, options: [value: string, text: string][], choose: (value: string) => void)}
  <fieldset class="row">
    <legend>{legend}</legend>
    <div class="radios">
      {#each options as [value, text] (value)}
        <label><input type="radio" name="{uid}-{name}" {value} checked={now === value} onchange={() => choose(value)} />{text}</label>
      {/each}
    </div>
  </fieldset>
{/snippet}

<dialog bind:this={dialog} aria-label="Settings" {...events} onclick={(event) => event.target === dialog && close()}>
  <div class="box">
    <nav>
      <h2>Settings</h2>
      <Tabs label="Settings" vertical value={category} items={CATEGORIES} choose={(value) => (app.settings = value)}>
        {#snippet tab(item)}<Icon name={icons[item.value]} />{item.label}{/snippet}
      </Tabs>
    </nav>
    <div class="panel" role="tabpanel" aria-label={CATEGORIES.find((c) => c.value === category)!.label}>
      <header>
        <h2>{CATEGORIES.find((c) => c.value === category)!.label}</h2>
        <button class="icon" aria-label="Close" title="Close (Esc)" onclick={close}><Icon name="close" /></button>
      </header>
      <!-- Focusable, so that the keyboard can scroll it. -->
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <div class="scroll" tabindex={category === "shortcuts" ? 0 : undefined}>
        {#if category === "general"}
          {@render radios("Theme", "theme", app.theme, [["light", "Light"], ["dark", "Dark"], ["system", "Same as the system"]], (value) => setTheme(value as Theme))}
          {@render radios("Density", "density", preferences.density, [["comfortable", "Comfortable"], ["compact", "Compact"]], (value) => set("density", value))}
          {@render choice("startup", "When Rustgres opens", [["restore", "Show the tabs as they were"], ["new", "Also open a new query"], ["connections", "Show the connections"]], "Tabs are always kept, whatever you choose.")}
          {@render toggle("groupTables", "Group tables by prefix", "Put tables sharing a prefix before the first underscore into folders.")}
          <div class="row">
            <div><strong>Panels</strong><p class="muted">Widths, heights and what is hidden are remembered for you.</p></div>
            <button onclick={resetLayout}>Reset panels</button>
          </div>
          <p class="note"><a class="muted" href="/licenses.txt" target="_blank" rel="noopener">Licences of the software in Rustgres</a></p>
        {:else if category === "editor"}
          {@render number("fontSize", "Font size", "px", FONT_SIZES.least, FONT_SIZES.most)}
          {@render choice("font", "Font", [["jetbrains", "JetBrains Mono"], ["system", "The system's own"]])}
          {@render choice("tabSize", "Tab size", [[2, "2 spaces"], [4, "4 spaces"], [8, "8 spaces"]], "Also used by the formatter.")}
          {@render toggle("wrap", "Wrap long lines", "Otherwise the editor scrolls sideways.")}
          {@render toggle("autocomplete", "Suggest while typing", "Ctrl+Space always asks for suggestions.")}
          {@render choice("keywordCase", "Keywords when formatting", [["upper", "UPPER CASE"], ["lower", "lower case"], ["preserve", "As written"]])}
        {:else if category === "execution"}
          {@render choice("rowLimit", "Row limit", limits.map((n) => [n, n ? `${n.toLocaleString("en")} rows` : "No limit"]), "The most rows a query returns. Rows load as you scroll, so large results are fine without one.")}
          {@render number("timeout", "Stop statements after", "seconds", 0, 86_400, "0 means never.")}
          {@render toggle("autocommit", "Commit each statement", "When off, changes wait until you choose Commit or Roll back.")}
          {@render toggle("confirmRisky", "Ask before risky statements", "DROP, TRUNCATE, and UPDATE or DELETE without WHERE.")}
        {:else if category === "results"}
          {@render choice("pageSize", "Rows on a page", [50, 100, 250, 500, 1000].map((n) => [n, n.toLocaleString("en")]), "How far Previous and Next move. Scrolling is never cut into pages.")}
          <div class="row">
            <div>
              <label for="{uid}-null">Show NULL as</label>
              <p id="{uid}-null-help" class={invalid.nullText ? "error" : "muted"}>
                {invalid.nullText ? `Enter 1 to ${NULL_LENGTH} characters.` : "Shown muted and slanted, so it never looks like text."}
              </p>
            </div>
            <input
              id="{uid}-null"
              value={preferences.nullText}
              aria-invalid={!!invalid.nullText}
              aria-describedby="{uid}-null-help"
              oninput={(event) => set("nullText", event.currentTarget.value)}
            />
          </div>
          {@render choice("booleans", "Show booleans as", [["postgres", "t and f"], ["words", "true and false"]])}
          {@render toggle("groupDigits", "Group digits", "1234567 is shown as 1,234,567.")}
          <p class="muted note">These change only what you see. Copies and exports keep the values as Postgres wrote them.</p>
        {:else if category === "connections"}
          {@render toggle("reconnect", "Reconnect on the next run", "After a lost connection. When off, Rustgres waits until you choose Reconnect.")}
          <h3>Saved connections</h3>
          <ul>
            {#each app.connections as connection (connection.id)}
              <li data-color={connection.color ?? ""}>
                <span class="mark"></span>
                <span class="about">
                  <strong>{connection.name}</strong>
                  <span class="muted">{connection.defaultSchema ? `Default schema: ${connection.defaultSchema}` : "No default schema"}</span>
                </span>
                {#if connection.id === "env"}<span class="muted">Set when the container starts</span>
                {:else}<button aria-label="Edit {connection.name}" onclick={() => edit(connection.id)}>Edit</button>{/if}
              </li>
            {/each}
          </ul>
        {:else}
          <dl>
            {#each shortcuts() as command (command.id)}
              <div>
                <dt>{command.title}{#if command.within}<span class="muted"> in the {command.within}</span>{/if}</dt>
                <dd><kbd>{shortcutText(command.shortcut!)}</kbd></dd>
              </div>
            {/each}
            <div><dt>Open the menu of a row or cell</dt><dd><kbd>{shortcutText("Shift+F10")}</kbd></dd></div>
            <div><dt>Ask for suggestions<span class="muted"> in the editor</span></dt><dd><kbd>Ctrl+Space</kbd></dd></div>
          </dl>
        {/if}
      </div>
      <footer>
        <span class="muted">{category === "shortcuts" ? "" : "Changes apply at once."}</span>
        {#if ON_PAGE[category]}<button onclick={restore}>Restore defaults</button>{/if}
      </footer>
    </div>
  </div>
</dialog>

<style>
  dialog { width: min(820px, 94vw); height: min(580px, 88vh); padding: 0; overflow: hidden; }
  .box { display: grid; grid-template-columns: 200px minmax(0, 1fr); height: 100%; }
  nav { padding: 16px 10px; border-right: 1px solid var(--border); background: var(--chrome); }
  nav h2 { margin: 0 0 12px 10px; }
  .panel { display: grid; grid-template-rows: auto minmax(0, 1fr) auto; min-width: 0; min-height: 0; }
  header, footer { display: flex; align-items: center; justify-content: space-between; padding: 12px 16px 12px 24px; }
  header { border-bottom: 1px solid var(--border); }
  footer { min-height: 54px; border-top: 1px solid var(--border); font-size: 12px; }
  .scroll { padding: 4px 24px 16px; overflow: auto; }
  .row { display: flex; align-items: center; justify-content: space-between; gap: 24px; min-height: 56px; margin: 0; padding: 10px 0; border: 0; border-bottom: 1px solid var(--border); }
  .row > div:first-child { min-width: 0; }
  .row label, .row strong, legend { font-weight: 500; }
  legend { float: left; padding: 0; }
  .row p { font-size: 12px; }
  .row select, .row > input:not(.switch) { flex: none; width: 210px; }
  .unit { display: flex; align-items: center; gap: 8px; color: var(--muted); }
  .unit input { width: 90px; color: var(--text); }
  .radios { display: flex; flex-wrap: wrap; gap: 4px 18px; }
  .radios label { display: flex; align-items: center; gap: 7px; font-weight: 400; }
  .switch { position: relative; flex: none; width: 36px; height: 20px; border: 1px solid var(--field); border-radius: 10px; background: var(--raised); appearance: none; cursor: pointer; transition: background-color var(--quick); }
  .switch::after { content: ""; position: absolute; top: 2px; left: 2px; width: 14px; height: 14px; border-radius: 50%; background: var(--field); transition: transform var(--quick); }
  .switch:checked { border-color: var(--accent); background: var(--accent); }
  .switch:checked::after { background: var(--on-accent); transform: translateX(16px); }
  .note { margin-top: 14px; font-size: 12px; }
  h3 { margin: 20px 0 8px; }
  ul { display: grid; gap: 6px; margin: 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; gap: 10px; padding: 8px 8px 8px 12px; border: 1px solid var(--border); border-radius: 8px; }
  .mark { width: 8px; height: 8px; border-radius: 50%; background: var(--mark); }
  .about { display: grid; flex: 1; min-width: 0; }
  li .muted { font-size: 12px; }
  li strong { font-weight: 500; }
  dl { margin: 0; }
  dl div { display: flex; justify-content: space-between; gap: 16px; padding: 7px 0; border-bottom: 1px solid var(--border); }
  dd { margin: 0; }
  @media (max-width: 640px) {
    .box { grid-template-columns: 1fr; grid-template-rows: auto minmax(0, 1fr); }
    nav { max-height: 150px; overflow: auto; border-right: 0; border-bottom: 1px solid var(--border); }
    .row { flex-wrap: wrap; }
  }
</style>
