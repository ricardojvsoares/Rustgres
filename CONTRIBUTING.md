# Contributing

Thank you for helping. Bug reports, ideas, documentation and code are all
welcome.

## Before you start

- **Security problems:** report them [privately](SECURITY.md), never in an issue.
- **Bugs and small fixes:** open a pull request directly, or an issue if you
  only want to report the bug.
- **New features and larger changes:** open an issue first and wait for an
  answer. That way you do not spend a weekend on something that will not be
  merged.

Issues labelled
[good first issue](https://github.com/ricardojvsoares/Rustgres/labels/good%20first%20issue)
are a good place to start.

## What fits

Rustgres is a calm, small tool for one person working with PostgreSQL. A change
fits if most users would notice it, if it keeps the tool small, and if the screen
stays quiet: a feature that few people need every day belongs in a menu or in
`Ctrl+K`, not on the toolbar. These do not fit: other databases, user accounts and roles, telemetry, and anything the page
loads from another site.

New screens use the colours, type and spacing in
[docs/brand/DESIGN.md](docs/brand/DESIGN.md), work in both themes, and can be
used with the keyboard alone. [docs/ROADMAP.md](docs/ROADMAP.md) lists what is
planned, and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains how the parts
fit together.

CI enforces limits on image size, startup, page size and memory. A change that
needs a higher limit has to be worth it, so explain why.

## Making a change

1. Fork the repository and create a branch.
2. Set up the tools as described under [Development](README.md#development).
3. For a bug, write a test that fails first. For a feature, add tests for it.
4. Run the checks:

   ```sh
   docker compose -f compose.test.yaml run --rm cargo fmt --check
   docker compose -f compose.test.yaml run --rm cargo clippy --all-targets -- -D warnings
   cd web && npm run check && npm test && npm run build && cd ..
   docker compose -f compose.test.yaml run --rm cargo test
   docker compose -f compose.test.yaml run --rm cargo build
   docker compose -f compose.test.yaml up -d --force-recreate app
   cd web && npm run e2e
   ```

5. Open a pull request that does one thing, and say how you tested it.

Every new dependency makes the image larger and adds code that has to be
trusted. Add one only if writing the code yourself would be worse, and say why.
Its licence text ships with Rustgres: after a change to `Cargo.lock`, the test
`licenses` tells you how to rewrite the list. A licence that is not yet on the
short list of accepted ones needs the maintainer's agreement first.

## Using AI tools

You may use them. Most of Rustgres was written with one. You are responsible for
what you submit: read it, test it, and be able to explain it. Say in the pull
request that you used one. Pull requests that nobody has read or run will be
closed.

## Review

The maintainer reviews every change and decides what is merged. If you hear
nothing for two weeks, write a comment. Not every good idea fits, and a "no" is
about the project, not about you.

By contributing, you agree that your work is published under the
[MIT licence](LICENSE), and to follow the [code of conduct](CODE_OF_CONDUCT.md).
