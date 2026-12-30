# Benchpress

Benchpress times software builds on a user's machine and publishes the results to benchpress.systems. The code is the source of truth. This file holds what the code cannot tell you.

## Layout

| Path | What it holds |
| --- | --- |
| `crates/core` | Shared by CLI and server: result schema, suite manifests, hashing, validation, flags |
| `crates/cli` | The `benchpress` binary: menu, runner, toolchains, hardware probes, publishing |
| `crates/server` | Website and API: one binary, one SQLite file, server-rendered templates and SVG charts |
| `xtask` | `cargo xtask suites-lock` |
| `suites/` | Suite manifests `<id>@<version>.toml` and `suites.lock` |
| `run.sh` | The launcher behind `curl … \| sh`, and the only way users run Benchpress |
| `Dockerfile`, `config/`, `.kamal/`, `.github/workflows/` | Deployment, backups and releases, explained in [docs/deploy.md](docs/deploy.md) |

## Checks

Run these before you commit. CI runs only on published releases or when started by hand from the Actions tab, so nothing else catches a failure.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
shellcheck run.sh   # when you change run.sh
```

[CONTRIBUTING.md](CONTRIBUTING.md) shows how to run the site locally and how to add a suite.

## Never

- Edit a published suite manifest. Results from the old text would no longer match their suite. Add a new version.
- Rename a `Rejection` code. Released clients depend on them.
- Add a field to the published result that identifies a person or machine: username, hostname, serial number, IP address or file path.
- Log IP addresses, request bodies, query strings or delete tokens on the server.
- Add an install path, a manual download or a self-update. Benchpress runs only through `run.sh` and leaves no binary behind.

Adding any field to the result document has a deploy order. The server rejects fields it does not know, so read [Releases](docs/deploy.md#releases) first.

## Code

- `benchpress-core` returns typed errors with `thiserror`. The binaries use `anyhow` and add context at each boundary.
- Outside tests, use `expect` only for an invariant the code just established, and name it in the message.
- The CLI writes to the terminal only through `crates/cli/src/output.rs`, which handles `NO_COLOR` and `--json`. With `--json`, stdout carries only the JSON document.
- When the CLI tells the user to run a command, build the text with `output::command` or `output::later`. Users have no `benchpress` on their `PATH`.
- Every public item in `benchpress-core` has a doc comment. Other comments are rare and explain why.
- Allow a Clippy lint in the workspace `Cargo.toml` when it fights the codebase, not with scattered attributes.
- Pages work without JavaScript. Colors come only from the `--bp-*` tokens in `static/tokens.css`, and yellow (`--bp-you`) is only for the viewer's own result, focus and text selection.

## Tests

Keep the suite small and test contracts only: suite hashes, validation, privacy of a result, isolation from the user's cargo settings, outlier grouping, and submit and unpublish. Add a row to an existing table test before you write a new test. Do not snapshot HTML or SVG.

## Documentation

Update the one place that covers a change, in the same commit. Do not add files or repeat a fact in two places.

| Covers | Lives in |
| --- | --- |
| What Benchpress is, how to run it, commands | [README.md](README.md) |
| What the launcher does and where data goes | `crates/server/templates/start.html` |
| Measurement, flags, validation, comparisons, privacy | `crates/server/templates/about.html`, with flag texts from `Flag::explain` |
| Local setup and adding a suite | [CONTRIBUTING.md](CONTRIBUTING.md) |
| Server, releases and backups | [docs/deploy.md](docs/deploy.md) |
