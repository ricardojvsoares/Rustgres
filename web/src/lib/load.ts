/**
 * Downloads a part of the page that the first load leaves out.
 *
 * It can fail long after the page was opened, because Rustgres was stopped or updated since. Chromium
 * and Firefox ask the server again on the next try. A reload helps where a browser remembers the
 * failure, and after an update, when the server no longer has the part that this page asks for.
 */
export async function load<T>(part: () => Promise<T>): Promise<T> {
  try {
    return await part();
  } catch {
    throw new Error(
      "This part of Rustgres could not be loaded. Check that its container is running, then try again. If that does not help, reload the page.",
    );
  }
}
