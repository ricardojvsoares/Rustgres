/** Rows are this tall unless the compact density makes them less. */
export const ROW_HEIGHT = 28;
export const COMPACT_HEIGHT = 24;
/** Browsers limit how tall an element can be. Firefox allows about 17 million pixels. */
export const MAX_HEIGHT = 8_000_000;

export const trackHeight = (total: number, row = ROW_HEIGHT) => Math.min(total * row, MAX_HEIGHT);

export const isScaled = (total: number, row = ROW_HEIGHT) => total * row > MAX_HEIGHT;

/** The furthest the first visible row can go, in rows and in pixels. */
function limits(viewport: number, total: number, height: number) {
  return {
    row: Math.max(0, total - viewport / height),
    top: Math.max(0, trackHeight(total, height) - viewport),
  };
}

/** The first visible row, with a fraction, for a scroll position. */
export function rowAt(scrollTop: number, viewport: number, total: number, height = ROW_HEIGHT): number {
  const { row, top } = limits(viewport, total, height);
  return top ? (Math.min(Math.max(scrollTop, 0), top) / top) * row : 0;
}

/** The scroll position that puts `first` at the top. */
export function scrollFor(first: number, viewport: number, total: number, height = ROW_HEIGHT): number {
  const { row, top } = limits(viewport, total, height);
  return row ? (Math.min(Math.max(first, 0), row) / row) * top : 0;
}

/** The whole numbers from the first to just before the last. */
export const range = (from: number, to: number) => Array.from({ length: Math.max(0, to - from) }, (_, i) => from + i);
