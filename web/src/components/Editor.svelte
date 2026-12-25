<script lang="ts" module>
  import type { EditorState } from "@codemirror/state";
  import type { Tab } from "../lib/tab.svelte";

  /** Each tab keeps its cursor and undo history, also while no editor is shown. */
  const states = new WeakMap<Tab, EditorState>();
</script>

<script lang="ts">
  import { EditorView } from "@codemirror/view";
  import { onMount } from "svelte";
  import { currentConnection, report } from "../lib/app.svelte";
  import { catalog } from "../lib/catalog.svelte";
  import { columnsIn, functionOptions, namespace } from "../lib/completion";
  import { editorState, language, setError, sqlWith, useChoices } from "../lib/editor";
  import { preferences } from "../lib/preferences.svelte";
  import { cursor, run, runAll, useEditor } from "../lib/run.svelte";

  let { tab }: { tab: Tab } = $props();

  let host: HTMLDivElement;
  let view = $state.raw<EditorView>();
  let shown: { tab: Tab; replaced: number } | undefined;

  onMount(() => {
    view = new EditorView({ parent: host });
    useEditor(view);
    return () => {
      useEditor(undefined);
      if (view && shown) states.set(shown.tab, view.state);
      view?.destroy();
    };
  });

  const choices = $derived({
    tabSize: preferences.tabSize, wrap: preferences.wrap, autocomplete: preferences.autocomplete,
  });

  $effect(() => {
    if (!view) return;
    const current = tab;
    const { replaced } = current;
    if (shown?.tab === current && shown.replaced === replaced) return;
    if (shown) states.set(shown.tab, view.state);
    const fresh = () =>
      editorState(
        current.sql,
        {
          run: () => run(current),
          runAll: () => runAll(current),
          cancel: () => {
            if (current.running) report(current.cancel());
            return current.running;
          },
          changed: (text) => current.edit(text),
          moved: (line, column, selected) => Object.assign(cursor, { line, column, selected }),
        },
        choices,
      );
    const saved = states.get(current);
    view.setState(saved && saved.doc.toString() === current.sql ? saved : fresh());
    shown = { tab: current, replaced };
    const { head } = view.state.selection.main;
    const line = view.state.doc.lineAt(head);
    Object.assign(cursor, { line: line.number, column: head - line.from + 1, selected: 0 });
    view.focus();
  });

  /** Completion follows the schema. */
  const sqlLanguage = $derived.by(() => {
    const { known } = catalog;
    const defaultSchema = currentConnection()?.defaultSchema || "public";
    return sqlWith({
      tables: namespace(known, catalog.schemas.map((schema) => schema.name)),
      defaultSchema,
      upperCase: preferences.keywordCase === "upper",
      columns: (text) => columnsIn(known, text),
      functions: functionOptions(known, defaultSchema, "public"),
    });
  });
  $effect(() => {
    void tab.id;
    void tab.replaced;
    view?.dispatch({ effects: [language.reconfigure(sqlLanguage), useChoices(choices)] });
  });

  // A change of font or size moves every line.
  $effect(() => {
    void [preferences.fontSize, preferences.font, preferences.density];
    view?.requestMeasure();
  });

  $effect(() => catalog.completeFor(tab.sql));

  $effect(() => {
    view?.dispatch({ effects: setError.of(tab.errorAt) });
  });
</script>

<div class="editor" bind:this={host}></div>

<style>
  .editor { height: 100%; min-height: 0; overflow: hidden; background: var(--bg); }
</style>
