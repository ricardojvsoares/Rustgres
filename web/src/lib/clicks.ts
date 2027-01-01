/**
 * Tells the second half of a double click from a click of its own. After the first half, something else can
 * be at the same place, and would be pressed before anybody has seen it.
 */
export function doubleClicks() {
  let first = { x: 0, y: 0, at: -Infinity };
  return {
    begin({ clientX, clientY, timeStamp }: MouseEvent) {
      first = { x: clientX, y: clientY, at: timeStamp };
    },
    /** A key that presses a button is no click here. */
    isSecond: ({ clientX, clientY, detail, timeStamp }: MouseEvent) =>
      detail > 0 && timeStamp - first.at < 1000 && Math.hypot(clientX - first.x, clientY - first.y) < 8,
  };
}
