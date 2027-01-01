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
  /** Which jump host it is, or `null` for the SSH server behind them. */
  jump: number | null;
  /** The whole key, as the server wants it back. */
  key: string;
  /** The one that was confirmed before, when it has changed. */
  previous: ServerKey | null;
}

export type SshProblems = Partial<Record<"host" | "port" | "user" | "secret", string>>;

type Address = Pick<SshFields, "host" | "port">;

/** A key, and the way to the server that showed it. The same address behind another server can be another machine. */
export interface Confirmed {
  key: KeyQuestion;
  way: Address[];
}

/*
 * A way holds the servers in the order in which they are called. What is asked about the last one of a way depends
 * on all of them.
 */

const isSamePlace = (way: Address[], other: Address[]) =>
  way.length === other.length && way.every(({ host, port }, n) => host.trim() === other[n]!.host.trim() && port === other[n]!.port);

/** The saved server that this way leads to, if it is the same way. */
const savedPlace = (way: SshFields[], saved: SavedSsh[]) =>
  isSamePlace(way, saved.slice(0, way.length)) ? saved[way.length - 1] : undefined;

const savedLogin = (way: SshFields[], saved: SavedSsh[]) =>
  way.every((ssh, n) => ssh.user.trim() === saved[n]?.user) ? savedPlace(way, saved) : undefined;

/** The ways to each of the servers. */
export const ways = <T>(servers: T[]) => servers.map((_, n) => servers.slice(0, n + 1));

export const savedWay = (saved: SavedSsh | null | undefined): SavedSsh[] => (saved ? [...savedWay(saved.through), saved] : []);

export const sshFields = (saved?: SavedSsh): SshFields => ({
  host: saved?.host ?? "",
  port: saved?.port ?? 22,
  user: saved?.user ?? "",
  login: saved?.login ?? "key",
  privateKey: "",
  passphrase: "",
  password: "",
});

/** What was confirmed in this form, unless that was for another way. The last answer comes first. */
export const confirmedKey = (way: SshFields[], confirmed: Confirmed[]) =>
  confirmed.find((one) => isSamePlace(way, one.way))?.key ?? null;

/** The key that somebody has confirmed for this way, here or before. */
export const knownKey = (way: SshFields[], saved: SavedSsh[], confirmed: Confirmed[]): ServerKey | null =>
  confirmedKey(way, confirmed) ?? savedPlace(way, saved)?.approved ?? null;

/** The saved server whose secret for this way to log in may be used. */
export function keptSecrets(way: SshFields[], saved: SavedSsh[]) {
  const same = savedLogin(way, saved);
  return same && (way.at(-1)!.login === "key" ? same.hasPrivateKey : same.hasPassword) ? same : undefined;
}

export const serverName = (jump: number | null) => (jump ? `jump host ${jump}` : "the SSH server");

export function sshProblems(way: SshFields[], saved: SavedSsh[], jump: number | null): SshProblems {
  const problems: SshProblems = {};
  const ssh = way.at(-1)!;
  const name = serverName(jump);
  if (!ssh.host.trim()) problems.host = `Enter the host of ${name}.`;
  if (!(Number.isInteger(ssh.port) && ssh.port! >= 1 && ssh.port! <= 65535)) problems.port = "Enter a port from 1 to 65535.";
  if (!ssh.user.trim()) problems.user = `Enter the user of ${name}.`;
  const isKey = ssh.login === "key";
  if (!(isKey ? ssh.privateKey.trim() : ssh.password) && !keptSecrets(way, saved)) {
    const secret = isKey ? `Enter the private key${jump ? ` of ${name}` : ""}` : `Enter the password of ${name}`;
    const before = jump ? saved.slice(0, -1)[jump - 1] : saved.at(-1);
    const isSame = !!before && !!savedLogin([ssh], [before]);
    const previous = isSame ? "way to it" : name.replace("the ", "");
    const wasSaved = isKey ? before?.hasPrivateKey : before?.hasPassword;
    problems.secret = `${secret}${wasSaved ? ` again. The saved one is only for the previous ${previous}.` : "."}`;
  }
  return problems;
}

/** In a secret, `null` means the saved one. */
export function sshBody(way: SshFields[], confirmed: Confirmed[]): object {
  const ssh = way.at(-1)!;
  const isKey = ssh.login === "key";
  return {
    host: ssh.host,
    port: ssh.port,
    user: ssh.user,
    login: ssh.login,
    privateKey: isKey && ssh.privateKey.trim() ? ssh.privateKey : null,
    passphrase: (isKey && ssh.passphrase) || null,
    password: (!isKey && ssh.password) || null,
    approvedKey: confirmedKey(way, confirmed)?.key ?? null,
    through: way.length > 1 ? sshBody(way.slice(0, -1), confirmed) : null,
  };
}

/** What a test asks when the server has another key than the confirmed one, or none was confirmed. */
export function keyQuestion(error: unknown): KeyQuestion | null {
  const body = error instanceof ApiFail ? (error.body as { sshKey?: KeyQuestion } | null) : null;
  return body?.sshKey ?? null;
}
