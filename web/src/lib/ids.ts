/**
 * A random UUID, which nobody can guess. `crypto.randomUUID` makes the same, but browsers have it
 * only over HTTPS and on localhost, and Rustgres is also opened over plain HTTP.
 */
export function newId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  // These bits say that it is a random one: version 4, in the usual variant.
  bytes[6] = (bytes[6]! & 0x0f) | 0x40;
  bytes[8] = (bytes[8]! & 0x3f) | 0x80;
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  return hex.replace(/^(.{8})(.{4})(.{4})(.{4})/, "$1-$2-$3-$4-");
}
