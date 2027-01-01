const isMac = navigator.platform.startsWith("Mac");

/** A shortcut such as `Ctrl+Shift+Enter`, as the keys of this computer are called. */
export const shortcutText = (shortcut: string) =>
  isMac ? shortcut.replace("Ctrl", "⌘").replace("Alt", "⌥").replace("Shift", "⇧").replaceAll("+", "") : shortcut;
