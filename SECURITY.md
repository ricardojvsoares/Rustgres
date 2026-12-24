# Security policy

## Reporting a vulnerability

Please do not open a public issue. Use
[Report a vulnerability](https://github.com/ricardojvsoares/Rustgres/security/advisories/new)
instead, which only the maintainer can read. Say which version you use, how to
reproduce the problem, and what an attacker gains.

Rustgres is maintained by one person in their free time. You can expect a first
answer within a week. Please allow time for a fix before you publish details. If
you would like credit, you will be named in the advisory.

## Supported versions

Only the latest release gets security fixes.

## What Rustgres protects

- Nobody can use the API without the password. Wrong passwords slow down
  further attempts.
- Other sites cannot make your browser send requests to Rustgres.
- Saved database passwords are encrypted, never sent to the browser, and only
  used for the host and port they were saved for.
- Data in your tables cannot run as code in the page.

Reports that break one of these are the most valuable.

## Known limits

These are by design, and [the README](README.md#security-please-read) says how
to deal with them:

- Rustgres does not speak HTTPS. Use it on your own computer or behind an HTTPS
  proxy.
- Anyone who is logged in can run any SQL that the database user may run.
- The generated encryption key is stored beside the data, unless you supply
  `RUSTGRES_KEY`.
- History, saved queries and open tabs are stored unencrypted. Passwords in
  `PASSWORD '…'` and in connection strings are removed from the history, but
  other secrets in your SQL are not recognised.
- The read-only switch prevents accidents, not attacks.
- The SSL modes `prefer` and `require` do not check the server's certificate.
  Use `verify-full` for that.
- Browsers share cookies between all ports of one host. Other programs that
  serve pages on your `localhost` can receive the Rustgres session cookie. The
  same holds for the cookie `rustgres_device`, which only shows that a browser
  has logged in before. It does not log anybody in.
- Anyone who can reach the port can make a browser that has never logged in wait,
  by sending wrong passwords.
