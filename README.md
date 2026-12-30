<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.png">
  <img alt="Benchpress" src="docs/assets/banner-light.png">
</picture>

Benchpress measures how fast your computer compiles software. It builds well-known open source projects several ways, from a clean release build to a rebuild after a small edit, and times each one. Every machine builds the same source with the same compiler version, so the times are comparable.

Use it to compare laptops before you buy, or to check whether an upgrade paid off. Published results are at [benchpress.systems](https://benchpress.systems), where you can see how your machine ranks.

<a href="https://benchpress.systems">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/result-dark.png">
    <img alt="A published result with the median time of each build and its rank among other machines" src="docs/assets/result-light.png">
  </picture>
</a>

## Run it

```sh
curl -fsSL https://benchpress.systems/run | sh
```

This opens a menu. There is nothing to install and no `sudo`: [`run.sh`](run.sh) downloads one binary, checks its SHA-256 and deletes it when you quit. [What the script does and where data goes](https://benchpress.systems/start).

To skip the menu, pass a command:

```sh
curl -fsSL https://benchpress.systems/run | sh -s -- run quick
```

You need:

- Linux on x86_64 or arm64, or a Mac with Apple Silicon.
- A C compiler, which Rust uses to link. Install `build-essential` on Debian and Ubuntu, `gcc` on Fedora, or run `xcode-select --install` on macOS.

You do not need Rust. Benchpress downloads each suite's toolchain into its own cache and never touches your `~/.rustup` or `~/.cargo`.

## Suites

| Tier | Project | Typical time | Disk |
| --- | --- | --- | --- |
| `quick` | ripgrep 16.0.0 | 1 to 4 minutes | 2 GB |
| `standard` | rust-analyzer 2026-11-16 | 8 to 30 minutes | 8 GB |
| `heavy` | nushell 0.117.0 | 20 to 90 minutes | 14 GB |

Each suite times five scenarios: a clean debug build, a clean release build, `cargo check`, and two incremental rebuilds after a one-function edit. The report shows the median of each. [How it measures and compares](https://benchpress.systems/about).

The first suites build Rust projects, because Rust's tooling makes an exact build easy to pin and repeat. Suites for other languages can follow.

## Commands

The menu covers all of these. Pass one after `sh -s --` to run it directly, and add `--help` for its options.

```
run <suite>        run quick, standard or heavy
list               list suites
results            list local results; `results show <id>` for one
submit <id>        publish a saved result
unpublish <id>     delete a published result
doctor             check hardware, C compiler, disk space and power state
clean [--all]      delete cached toolchains, sources and builds (--all: results too)
```

## Privacy

Results stay on your machine unless you publish them. A published result has no username, hostname, IP address or file path, and you can unpublish it from the same machine. `clean --all` deletes the token that this needs. [Everything a result contains](https://benchpress.systems/about#privacy).

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) covers local setup and adding a suite. Coding agents start at [AGENTS.md](AGENTS.md).

## License

MIT. See [LICENSE](LICENSE).
