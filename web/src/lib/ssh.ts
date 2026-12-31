import { ApiFail, type SavedSsh, type ServerKey, type SshLogin } from "./api";

/** What the form holds about an SSH server. */
export interface SshFields {
  host: string;
  /** `null` while the field is empty. */
  port: number | null;
  user: string;
  login: SshLogin;
  privateKey: string;
  passphrase: string;
  password: string;
}

/** The key that a server has shown. Whoever confirms it lets Rustgres log in there. */
export interface KeyQuestion extends ServerKey {
  host: string;
  port: number;
  /** The whole key, as the server wants it back. */
  key: string;
  /** The one that was confirmed before, when it has changed. */
  previous: ServerKey | null;
}

export type SshProblems = Partial<Record<"host" | "port" | "user" | "secret", string>>;

type Address = Pick<SshFields, "host" | "port">;
const isSameAddress = (one: Address, other: Address) => one.host.trim() === other.host.trim() && one.port === other.port;

const isSameLogin = (ssh: SshFields, saved: SavedSsh) => isSameAddress(ssh, saved) && ssh.user.trim() === saved.user;

export const sshFields = (saved: SavedSsh | null | undefined): SshFields => ({
  host: saved?.host ?? "",
  port: saved?.port ?? 22,
  user: saved?.user ?? "",
  login: saved?.login ?? "key",
  privateKey: "",
  passphrase: "",
  password: "",
});

/** What was confirmed in this form, unless that was for another host or port. */
export const confirmedKey = (ssh: SshFields, confirmed: KeyQuestion | null) =>
  confirmed && isSameAddress(ssh, confirmed) ? confirmed : null;

/** Whether nobody has confirmed a key for this address yet. */
export const needsKey = (ssh: SshFields, saved: SavedSsh | null | undefined, confirmed: KeyQuestion | null) =>
  !confirmedKey(ssh, confirmed) && !(saved?.approved && isSameAddress(ssh, saved));

/** Whether the secret for this way to log in is saved, and may be used for this server and user. */
export const keepsSecret = (ssh: SshFields, saved: SavedSsh | null | undefined) =>
  !!saved && isSameLogin(ssh, saved) && (ssh.login === "key" ? saved.hasPrivateKey : saved.hasPassword);

export function sshProblems(ssh: SshFields, saved: SavedSsh | null | undefined): SshProblems {
  const problems: SshProblems = {};
  if (!ssh.host.trim()) problems.host = "Enter the host of the SSH server.";
  if (!(Number.isInteger(ssh.port) && ssh.port! >= 1 && ssh.port! <= 65535)) problems.port = "Enter a port from 1 to 65535.";
  if (!ssh.user.trim()) problems.user = "Enter the user of the SSH server.";
  const isKey = ssh.login === "key";
  if (!(isKey ? ssh.privateKey.trim() : ssh.password) && !keepsSecret(ssh, saved)) {
    const secret = isKey ? "Enter the private key" : "Enter the password of the SSH server";
    const wasSaved = isKey ? saved?.hasPrivateKey : saved?.hasPassword;
    problems.secret = `${secret}${wasSaved ? " again. The saved one is only for the previous SSH server." : "."}`;
  }
  return problems;
}

/** In a secret, `null` means the saved one. */
export function sshBody(ssh: SshFields, confirmed: KeyQuestion | null) {
  const isKey = ssh.login === "key";
  return {
    host: ssh.host,
    port: ssh.port,
    user: ssh.user,
    login: ssh.login,
    privateKey: isKey && ssh.privateKey.trim() ? ssh.privateKey : null,
    passphrase: (isKey && ssh.passphrase) || null,
    password: (!isKey && ssh.password) || null,
    approvedKey: confirmedKey(ssh, confirmed)?.key ?? null,
  };
}

/** What a test asks when the server has another key than the confirmed one, or none was confirmed. */
export function keyQuestion(error: unknown): KeyQuestion | null {
  const body = error instanceof ApiFail ? (error.body as { sshKey?: KeyQuestion } | null) : null;
  return body?.sshKey ?? null;
}
