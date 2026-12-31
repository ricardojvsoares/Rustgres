/** Aborted as soon as the user presses a key or clicks. A key that is still held is not a new one. */
export function nextAct(): AbortSignal {
  const act = new AbortController();
  const went = (event: Event) => (event as KeyboardEvent).repeat || act.abort();
  for (const type of ["keydown", "pointerdown"]) addEventListener(type, went, { capture: true, signal: act.signal });
  return act.signal;
}
