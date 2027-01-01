import { expect, test } from "vitest";
import { ApiFail, type SavedSsh } from "./api";
import {
  confirmedKey, keptSecrets, keyQuestion, knownKey, savedWay, sshBody, sshFields, sshProblems, ways, type Confirmed, type KeyQuestion,
} from "./ssh";

const saved: SavedSsh = {
  host: "bastion", port: 22, user: "ana", login: "key",
  hasPrivateKey: true, hasPassphrase: true, hasPassword: false,
  approved: { kind: "ED25519", fingerprint: "SHA256:old" }, through: null,
};
const question: KeyQuestion = {
  host: "bastion", port: 22, jump: null, kind: "ED25519", fingerprint: "SHA256:new", key: "ssh-ed25519 AAAA", previous: null,
};
const confirmed: Confirmed[] = [{ key: question, way: [{ host: "bastion", port: 22 }] }];
/** The form of the saved server after a change. */
const way = (change: object) => [{ ...sshFields(saved), ...change }];

/** Two jump hosts before the same server. */
const outside: SavedSsh = { ...saved, host: "outside", user: "one", login: "password", hasPrivateKey: false, hasPassphrase: false, hasPassword: true };
const inside: SavedSsh = { ...saved, host: "inside", port: 2222, user: "two", through: outside };
const far = savedWay({ ...saved, through: inside });
const farWay = (n = 0, change: object = {}) => far.map((server, m) => ({ ...sshFields(server), ...(n === m ? change : {}) }));

test("a saved server is shown without its secrets", () => {
  expect(sshFields(saved)).toEqual({ host: "bastion", port: 22, user: "ana", login: "key", privateKey: "", passphrase: "", password: "" });
  expect(sshFields()).toMatchObject({ host: "", port: 22, user: "", login: "key" });
  expect(savedWay(null)).toEqual([]);
  expect(far.map(({ host }) => host)).toEqual(["outside", "inside", "bastion"]);
});

test("a confirmed key counts only for the host and port that showed it", () => {
  expect(confirmedKey(way({}), confirmed)).toBe(question);
  // Neither spaces nor another user make it another server.
  expect(confirmedKey(way({ host: " bastion ", user: "eva" }), confirmed)).toBe(question);
  for (const change of [{ host: "other" }, { port: 23 }, { port: null }]) {
    expect(confirmedKey(way(change), confirmed)).toBeNull();
    expect(sshBody(way(change), confirmed)).toMatchObject({ approvedKey: null });
  }
  expect(confirmedKey(way({}), [])).toBeNull();
  expect(sshBody(way({}), confirmed)).toMatchObject({ approvedKey: question.key });
  // The last answer counts.
  const later = { ...confirmed[0]!, key: { ...question, key: "ssh-ed25519 BBBB" } };
  expect(confirmedKey(way({}), [later, ...confirmed])).toBe(later.key);
});

test("the server has to show its key when nobody confirmed it for this address", () => {
  expect(knownKey(way({}), [saved], [])).toBe(saved.approved);
  expect(knownKey(way({ user: "eva" }), [saved], [])).toBe(saved.approved);
  expect(knownKey(way({ port: 23 }), [saved], [])).toBeNull();
  expect(knownKey(way({ host: "other" }), [saved], [])).toBeNull();
  expect(knownKey(way({ host: "other" }), [saved], [{ key: question, way: [{ host: "other", port: 22 }] }])).toBe(question);
  expect(knownKey(way({}), [], [])).toBeNull();
  // The newly confirmed one replaces the saved one.
  expect(knownKey(way({}), [saved], confirmed)).toBe(question);
});

test("behind another jump host, every key has to be confirmed again", () => {
  const known = (servers: ReturnType<typeof farWay>) => ways(servers).map((way) => !!knownKey(way, far, []));
  expect(known(farWay())).toEqual([true, true, true]);
  expect(known(farWay(0, { user: "eva" }))).toEqual([true, true, true]);
  expect(known(farWay(0, { host: "other" }))).toEqual([false, false, false]);
  expect(known(farWay(1, { port: 23 }))).toEqual([true, false, false]);
  expect(known(farWay(2, { host: "other" }))).toEqual([true, true, false]);
  const [first, second, last] = farWay();
  expect(known([second!, first!, last!])).toEqual([false, false, false]);
  expect(known([first!, last!])).toEqual([true, false]);
  expect(known([last!])).toEqual([false]);
  // What was confirmed here for the server alone does not count behind another one.
  expect(confirmedKey([first!, last!], confirmed)).toBeNull();
  expect(confirmedKey([last!], confirmed)).toBe(question);
});

test("only the secrets of the chosen way are sent, and an empty one keeps the saved one", () => {
  const all = way({ privateKey: "k", passphrase: "p", password: "w" });
  expect(sshBody(all, [])).toEqual({
    host: "bastion", port: 22, user: "ana", login: "key", privateKey: "k", passphrase: "p", password: null, approvedKey: null, through: null,
  });
  expect(sshBody([{ ...all[0]!, login: "password" }], [])).toMatchObject({ privateKey: null, passphrase: null, password: "w" });
  expect(sshBody(way({ privateKey: " \n" }), [])).toMatchObject({ privateKey: null });
  expect(sshBody(way({}), [])).toMatchObject({ privateKey: null, passphrase: null, password: null });
});

test("each server is sent with its own secret and key, and with the one before it", () => {
  const key = { key: question, way: far.slice(0, 2) };
  expect(sshBody(farWay(0, { password: "w" }), [key])).toMatchObject({
    host: "bastion", password: null, approvedKey: null,
    through: {
      host: "inside", password: null, approvedKey: question.key,
      through: { host: "outside", password: "w", approvedKey: null, through: null },
    },
  });
});

test("a saved secret counts only for the server, user and way it was entered for", () => {
  expect(keptSecrets(way({ host: "bastion " }), [saved])).toBe(saved);
  for (const change of [{ host: "other" }, { port: 23 }, { user: "eva" }, { login: "password" }]) {
    expect(keptSecrets(way(change), [saved])).toBeUndefined();
  }
  expect(keptSecrets(way({}), [{ ...saved, hasPrivateKey: false }])).toBeUndefined();
  const byPassword: SavedSsh = { ...saved, login: "password", hasPassword: true };
  expect(keptSecrets(way({ login: "password" }), [byPassword])).toBe(byPassword);
  expect(keptSecrets(way({}), [])).toBeUndefined();
});

test("no saved secret goes to a server behind a changed one", () => {
  const kept = (servers: ReturnType<typeof farWay>) => ways(servers).map((way) => keptSecrets(way, far)?.host);
  expect(kept(farWay())).toEqual(["outside", "inside", "bastion"]);
  for (const change of [{ host: "other" }, { port: 23 }, { user: "eva" }]) {
    expect(kept(farWay(0, change))).toEqual([undefined, undefined, undefined]);
    expect(kept(farWay(1, change))).toEqual(["outside", undefined, undefined]);
    expect(kept(farWay(2, change))).toEqual(["outside", "inside", undefined]);
  }
  const [first, second, last] = farWay();
  expect(kept([second!, first!, last!])).toEqual([undefined, undefined, undefined]);
  expect(kept([first!, last!])).toEqual(["outside", undefined]);
  expect(kept([last!])).toEqual([undefined]);
});

test("what is missing is named, and why a saved secret is not enough", () => {
  expect(sshProblems(way({}), [saved], null)).toEqual({});
  expect(sshProblems([sshFields()], [], null)).toEqual({
    host: "Enter the host of the SSH server.", user: "Enter the user of the SSH server.", secret: "Enter the private key.",
  });
  for (const port of [null, 0, 65536, 2.5]) expect(sshProblems(way({ port }), [saved], null).port).toBe("Enter a port from 1 to 65535.");
  expect(sshProblems(way({ port: 23 }), [saved], null)).toEqual({
    secret: "Enter the private key again. The saved one is only for the previous SSH server.",
  });
  expect(sshProblems(way({ port: 23, privateKey: "k" }), [saved], null)).toEqual({});
  expect(sshProblems(way({ login: "password" }), [saved], null)).toEqual({ secret: "Enter the password of the SSH server." });
  expect(sshProblems(way({ user: "eva", login: "password" }), [{ ...saved, login: "password", hasPassword: true }], null)).toEqual({
    secret: "Enter the password of the SSH server again. The saved one is only for the previous SSH server.",
  });
});

test("what is missing for a jump host is named after it", () => {
  const problems = (servers: ReturnType<typeof farWay>) =>
    ways(servers).map((way, n) => sshProblems(way, far, n < servers.length - 1 ? n + 1 : null).secret);
  expect(problems(farWay())).toEqual([undefined, undefined, undefined]);
  expect(problems(farWay(0, { host: "other" }))).toEqual([
    "Enter the password of jump host 1 again. The saved one is only for the previous jump host 1.",
    "Enter the private key of jump host 2 again. The saved one is only for the previous way to it.",
    "Enter the private key again. The saved one is only for the previous way to it.",
  ]);
  const [first, , last] = farWay();
  // A new one had no secret before.
  expect(problems([first!, sshFields(), last!])[1]).toBe("Enter the private key of jump host 2 again. The saved one is only for the previous jump host 2.");
  expect(sshProblems([first!, sshFields()], [saved], 2)).toEqual({
    host: "Enter the host of jump host 2.", user: "Enter the user of jump host 2.", secret: "Enter the private key of jump host 2.",
  });
});

test("only an answer with a key is a question about it", () => {
  const fail = (code: string, body: unknown) => new ApiFail(409, code, "The key is not approved.", null, body);
  expect(keyQuestion(fail("ssh_key_unknown", { sshKey: question }))).toBe(question);
  expect(keyQuestion(fail("ssh_key_changed", { sshKey: question }))).toBe(question);
  expect(keyQuestion(fail("busy", { error: {} }))).toBeNull();
  expect(keyQuestion(fail("busy", null))).toBeNull();
  expect(keyQuestion(new Error("no"))).toBeNull();
});
