import { expect, test } from "vitest";
import { ApiFail, type SavedSsh } from "./api";
import { confirmedKey, keepsSecret, keyQuestion, needsKey, sshBody, sshFields, sshProblems, type KeyQuestion } from "./ssh";

const saved: SavedSsh = {
  host: "bastion", port: 22, user: "ana", login: "key",
  hasPrivateKey: true, hasPassphrase: true, hasPassword: false,
  approved: { kind: "ED25519", fingerprint: "SHA256:old" },
};
const question: KeyQuestion = {
  host: "bastion", port: 22, kind: "ED25519", fingerprint: "SHA256:new", key: "ssh-ed25519 AAAA", previous: null,
};
const with_ = (change: object) => ({ ...sshFields(saved), ...change });

test("a saved server is shown without its secrets", () => {
  expect(sshFields(saved)).toEqual({ host: "bastion", port: 22, user: "ana", login: "key", privateKey: "", passphrase: "", password: "" });
  expect(sshFields(null)).toMatchObject({ host: "", port: 22, user: "", login: "key" });
});

test("a confirmed key counts only for the host and port that showed it", () => {
  expect(confirmedKey(with_({}), question)).toBe(question);
  // Neither spaces nor another user make it another server.
  expect(confirmedKey(with_({ host: " bastion ", user: "eva" }), question)).toBe(question);
  for (const change of [{ host: "other" }, { port: 23 }, { port: null }]) {
    expect(confirmedKey(with_(change), question)).toBeNull();
    expect(sshBody(with_(change), question).approvedKey).toBeNull();
  }
  expect(confirmedKey(with_({}), null)).toBeNull();
  expect(sshBody(with_({}), question).approvedKey).toBe(question.key);
});

test("the server has to show its key when nobody confirmed it for this address", () => {
  expect(needsKey(with_({}), saved, null)).toBe(false);
  expect(needsKey(with_({ user: "eva" }), saved, null)).toBe(false);
  expect(needsKey(with_({ port: 23 }), saved, null)).toBe(true);
  expect(needsKey(with_({ host: "other" }), saved, null)).toBe(true);
  expect(needsKey(with_({ host: "other" }), saved, { ...question, host: "other" })).toBe(false);
  expect(needsKey(with_({}), null, null)).toBe(true);
});

test("only the secrets of the chosen way are sent, and an empty one keeps the saved one", () => {
  const all = with_({ privateKey: "k", passphrase: "p", password: "w" });
  expect(sshBody(all, null)).toEqual({
    host: "bastion", port: 22, user: "ana", login: "key", privateKey: "k", passphrase: "p", password: null, approvedKey: null,
  });
  expect(sshBody({ ...all, login: "password" }, null)).toMatchObject({ privateKey: null, passphrase: null, password: "w" });
  expect(sshBody(with_({ privateKey: " \n" }), null).privateKey).toBeNull();
  expect(sshBody(with_({}), null)).toMatchObject({ privateKey: null, passphrase: null, password: null });
});

test("a saved secret counts only for the server, user and way it was entered for", () => {
  expect(keepsSecret(with_({ host: "bastion " }), saved)).toBe(true);
  for (const change of [{ host: "other" }, { port: 23 }, { user: "eva" }, { login: "password" }]) {
    expect(keepsSecret(with_(change), saved)).toBe(false);
  }
  expect(keepsSecret(with_({}), { ...saved, hasPrivateKey: false })).toBe(false);
  expect(keepsSecret(with_({ login: "password" }), { ...saved, login: "password", hasPassword: true })).toBe(true);
  expect(keepsSecret(with_({}), null)).toBe(false);
});

test("what is missing is named, and why a saved secret is not enough", () => {
  expect(sshProblems(with_({}), saved)).toEqual({});
  expect(sshProblems(sshFields(null), null)).toEqual({
    host: "Enter the host of the SSH server.", user: "Enter the user of the SSH server.", secret: "Enter the private key.",
  });
  for (const port of [null, 0, 65536, 2.5]) expect(sshProblems(with_({ port }), saved).port).toBe("Enter a port from 1 to 65535.");
  expect(sshProblems(with_({ port: 23 }), saved)).toEqual({
    secret: "Enter the private key again. The saved one is only for the previous SSH server.",
  });
  expect(sshProblems(with_({ port: 23, privateKey: "k" }), saved)).toEqual({});
  expect(sshProblems(with_({ login: "password" }), saved)).toEqual({ secret: "Enter the password of the SSH server." });
  expect(sshProblems(with_({ user: "eva", login: "password" }), { ...saved, login: "password", hasPassword: true })).toEqual({
    secret: "Enter the password of the SSH server again. The saved one is only for the previous SSH server.",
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
