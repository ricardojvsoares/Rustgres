<script lang="ts">
  import { closing } from "../lib/dialog";
  import { serverName, type KeyQuestion } from "../lib/ssh";

  let { question, answer }: { question: KeyQuestion; answer: (yes: boolean) => void } = $props();
  let dialog: HTMLDialogElement;
  let cancel: HTMLButtonElement;
  let yes = false;
  const { close, events } = closing(() => dialog, () => answer(yes));

  const server = $derived(`${question.host}:${question.port}`);

  /** Whether somebody says that the key was compared. */
  let compared = $state(false);
  /** Whether each fingerprint was on the screen. In a small window one has to scroll to them. */
  let seen = $state(false);
  /**
   * Why the key cannot be accepted yet. The question can come while somebody is still typing or clicking in
   * the form. Accepting takes the box and the button, and Tab leads from Cancel to the button, so nothing
   * that was meant for the form gets that far, however long the question was open.
   */
  const missing = $derived(
    !seen ? `First look at the fingerprint${question.previous ? "s" : ""} above.` : !compared ? "First tick the box." : "",
  );

  function confirm() {
    if (missing) return;
    yes = true;
    close();
  }

  /** Follows which fingerprints were seen as a whole, or as much of one as fits. */
  function watch() {
    const unseen = new Set(dialog.querySelectorAll("dd"));
    const observer = new IntersectionObserver(
      (entries) => {
        for (const { target, intersectionRatio, intersectionRect, rootBounds } of entries) {
          const fills = !!rootBounds && intersectionRect.height > rootBounds.height / 2;
          if (intersectionRatio > 0.99 || fills) unseen.delete(target as HTMLElement);
        }
        seen = !unseen.size;
      },
      { threshold: [0, 0.25, 0.5, 0.75, 1] },
    );
    unseen.forEach((print) => observer.observe(print));
    return () => observer.disconnect();
  }

  $effect(() => {
    dialog.showModal();
    // The safe answer has the focus. The question still begins at its top, also where it does not fit.
    cancel.focus({ preventScroll: true });
    dialog.scrollTop = 0;
    return watch();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="key-title" aria-describedby="key-text key-prints" {...events}>
  {#if question.previous}
    <h2 id="key-title">The key of {serverName(question.jump)} has changed</h2>
    <p id="key-text">
      {server} shows another key than the one you confirmed. The server may have been set up again, but
      somebody else may be answering in its place to get your login. No login was sent to it. Do not use the new
      key before you know why it changed.
    </p>
    <dl id="key-prints">
      <dt>Confirmed before</dt>
      <dd>{question.previous.kind} {question.previous.fingerprint}</dd>
      <dt>Shown now</dt>
      <dd>{question.kind} {question.fingerprint}</dd>
    </dl>
  {:else}
    <h2 id="key-title">{question.jump ? `Is this the right key for ${serverName(question.jump)}?` : "Is this the right SSH server?"}</h2>
    <p id="key-text">
      Nobody has confirmed the key of {server} yet. No login was sent to it. Trust the key only if it is the one
      of your server.
    </p>
    <dl id="key-prints">
      <dt>Key of {server}</dt>
      <dd>{question.kind} {question.fingerprint}</dd>
    </dl>
  {/if}
  <p>To compare, run this on the server. It must print the same fingerprint:</p>
  <pre>ssh-keygen -lf /etc/ssh/ssh_host_{question.kind.toLowerCase()}_key.pub</pre>
  <label>
    <input type="checkbox" bind:checked={compared} />
    {question.previous ? "I know why the key has changed, and the new fingerprint is the right one." : "This is the fingerprint of my server."}
  </label>
  <div>
    <span id="key-missing">{missing}</span>
    <button bind:this={cancel} onclick={close}>Cancel</button>
    <button class={question.previous ? "danger" : "primary"} aria-disabled={!!missing} aria-describedby="key-missing" onclick={confirm}>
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
  label { display: flex; gap: 8px; margin-top: 14px; cursor: pointer; }
  input { flex: none; margin-top: 3px; }
  div { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 8px; margin-top: 20px; }
  span { flex: 1; min-width: 120px; color: var(--muted); font-size: 12px; }
</style>
