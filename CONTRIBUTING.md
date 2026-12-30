# Contributing

Bug reports and small, focused fixes are welcome. Open an issue before you start on a feature or a new suite.

`rust-toolchain.toml` pins the toolchain, so `rustup` installs it on the first `cargo` command. [AGENTS.md](AGENTS.md) has the checks to run before every push and the rules for code, tests and docs. They apply to people too. CI does not run on pull requests, so say in yours what you ran.

Contributions are licensed under MIT, like the rest of the project.

## Run the site locally

```sh
BENCHPRESS_DB=dev.db cargo run -p benchpress-server -- seed --count 40
BENCHPRESS_DB=dev.db cargo run -p benchpress-server
```

Open http://localhost:8080. Seed results are fake, and the site shows a banner while any exist.

To run the CLI from source against that server:

```sh
BENCHPRESS_SERVER=http://localhost:8080 cargo run -p benchpress -- run quick
```

## Add a suite

A suite is a TOML manifest in `suites/`, named `<id>@<version>.toml`. The CLI and server embed every manifest at build time.

### 1. Pick a project

- It builds with a pinned stable toolchain on Linux x86_64, Linux aarch64 and macOS aarch64.
- It needs a C compiler at most. OpenSSL, GTK and other system libraries rule a project out.
- Its build scripts download nothing, because timed builds run with `--offline`.
- It has a `Cargo.lock` at the pinned commit.

### 2. Write the manifest

Copy the newest manifest of the closest tier and change:

- `id`, `version`, `tier`, `display_name` and `description`.
- `[source]`: the repository, the full 40-character commit, and the SHA-256 of `https://github.com/<org>/<repo>/archive/<commit>.tar.gz`. Get the hash with `curl -fsSL <url> | sha256sum`.
- `[build] package`, the package that holds the binary you want.
- `touch` in the two incremental scenarios. `incremental-leaf` edits a file only the final binary depends on. `incremental-core` edits a library most of the workspace depends on. Before each run the CLI appends a hidden `pub fn` to the file, so pick files where that compiles without warnings turning into errors.
- `min_wall_ms` per scenario: about a third of the time you expect on a fast desktop. The server rejects faster runs.
- `[requirements]`: disk space and estimated minutes.

### 3. Test it

```sh
cargo run -p benchpress -- run --suite-file suites/<id>@<version>.toml --runs 1 --cooldown 0 --no-submit
```

Run it on each supported platform. The `Suites` workflow, started by hand from the Actions tab, builds the committed suites on GitHub's Linux x86_64, Linux arm64 and macOS runners.

### 4. Lock it

```sh
cargo xtask suites-lock
```

This records the manifest's hash in `suites/suites.lock`. A test fails when a manifest and its hash differ. After a release, any change to a suite needs a new version in a new file.
