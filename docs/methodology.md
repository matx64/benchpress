# Methodology

This page describes what a Benchpress run measures and how the site turns runs into the numbers it shows.

## What runs

A suite pins one Rust project at an exact commit and one exact toolchain version. The CLI downloads the project's source archive and checks its SHA-256 against the manifest. It installs the toolchain into its own rustup home under the Benchpress cache, so the run never uses or changes your toolchains. Build directories live outside your home directory and are removed after every run, including after Ctrl-C. [Local data](../README.md#local-data) lists where everything goes and how to remove it. `cargo fetch` downloads dependencies before any timing starts, and every timed build passes `--locked --offline`.

Each suite has five scenarios:

| Scenario | Command | Starting state |
| --- | --- | --- |
| Clean debug | `cargo build` | empty target directory |
| Incremental leaf | `cargo build` | after a clean debug build, with a new function appended to a file in the binary crate |
| Incremental core | `cargo build` | same, with the edit in a library most of the workspace depends on |
| Clean release | `cargo build --release` | empty target directory |
| Check | `cargo check` | empty target directory |

Before each incremental run, the CLI appends a new public function to the touched file:

```rust
#[doc(hidden)]
#[allow(dead_code)]
pub fn benchpress_edit_2() -> u64 {
    2
}
```

That is a real code change. rustc type-checks and generates code for the new function, and in a library the crate's public interface changes, so every crate that depends on it is checked again before the binary is relinked. rustc's incremental cache still reuses everything the edit does not affect, as it would for a developer. Before every run after the first, the CLI restores the original file and rebuilds without timing it, so each run measures the same change: one new function in an otherwise unchanged project. The CLI restores the original file after the scenario, including after Ctrl-C.

Version 2 suites kept every earlier function in the file, so each run added one more. In a large crate the times then followed how many functions the file held rather than the machine: on nushell's core library run times rose by about a third in the same pattern on both machines tested. Suites before version 2 appended a comment instead. A comment changes no code, so those incremental times measure only cargo's checks, rustc's re-verification and the link.

Clean scenarios run three times and incremental scenarios five (the `[runs]` table and each scenario's `runs` in the manifest). Incremental runs take seconds, and the extra two keep one slow run from deciding the median. The quick suite also runs one unmeasured warmup build first. The CLI waits 10 seconds between runs by default (`--cooldown`), then flushes pending disk writes so the previous build's output is not written back during the next measurement.

## Isolation

Cargo and rustc read settings from the environment and from config files, and any of them can change build time. The CLI starts cargo with an empty environment and adds back only `PATH` (the pinned toolchain first), `HOME`, `TMPDIR`, `LANG=C` and `TERM`. `CARGO_HOME` points at a cargo home that Benchpress owns, and it deletes any `config.toml` it finds there. Variables such as `RUSTFLAGS`, `RUSTC_WRAPPER` and `CARGO_TARGET_DIR` never reach the build. The result lists the names of the variables it cleared, never their values. The work directory lives outside your home directory, so cargo config files in parent directories do not apply.

## Measurement

- Wall time is the elapsed time of the cargo process, measured with a monotonic clock.
- CPU time is user plus system time of cargo and every process it waited for, from `getrusage(RUSAGE_CHILDREN)` before and after the run.
- Threads busy is CPU time divided by wall time: the number of hardware threads the build kept working on average. On a CPU with SMT, two threads share one core, so a build can saturate the cores well below the thread count.
- A sampler thread reads system memory, swap and, on Linux, memory pressure (PSI) every 250 ms. Peak memory is the highest system memory use during the run minus the level just before it started, so it includes everything the build spawned.
- The run records power source, low power mode, thermal state on macOS and the CPU governor on Linux.

The summary for a scenario is the median wall time with the minimum, maximum and coefficient of variation (sample standard deviation divided by the mean).

## Flags

The server accepts results taken in poor conditions but marks them. Charts and rankings leave flagged results out unless you tick "Include flagged". High variance is the exception: only the noisy scenarios are left out, and the result's steady scenarios still count.

| Flag | When |
| --- | --- |
| Battery | the machine ran on battery power |
| Low power | low power mode or a power-saving profile was active |
| Virtualized | the CLI detected a virtual machine or container |
| High variance | a scenario's coefficient of variation is above 10% and its slowest run is more than 100 ms slower than its fastest |
| Outlier | a scenario's median is more than 1.5 times faster or slower than the median of at least four other unflagged results with the same suite version, CPU family, RAM size and OS (scenarios with high variance are left out on both sides), and at least two thirds of those results lie within 1.5 times of the peers' median. The server recomputes this flag whenever results change and never stores it, so the result rejoins comparisons once enough results agree with it |

The server stores the other flags and recomputes them from the raw results each time it starts, so a changed rule also applies to results already published.

## Validation

The server rejects a result when its suite hash does not match the suite it names, when a scenario is missing or has too few runs, when a run failed, or when numbers are implausible: wall time under the scenario's floor, CPU use above 110%, memory use above RAM plus swap, or a summary that does not match its runs. The server recomputes every summary from the raw runs and rejects the result on any difference. It also rejects a result whose client build target does not match the OS and CPU architecture it reports.

## Integrity

Results come from machines the server does not control, so nothing can prove that a submitted number came from a real run. Anyone can modify the open-source client or post JSON by hand. Benchpress makes fake results costly to submit and limits what they can change.

- Validation rejects documents that no real run could produce, as described above.
- Outlier detection holds back a result that disagrees with its configuration's peers when at least two thirds of those peers agree with each other, so one fake result cannot move a configuration's numbers once it has a few honest results. Many coordinated fakes still can. Medians, not means, drive every chart and ranking.
- Each network (an IPv4 address or an IPv6 /64) can submit 10 results in a burst, then one every six minutes, and an identical document is accepted only once.
- The operator can unpublish any result with the admin token.

A configuration with fewer than five unflagged results has no peers to compare against, so treat its numbers as provisional.

## Comparisons

The site groups results into configurations: the same CPU model, memory size (rounded to a standard size) and operating system. A configuration's time is the median of its results' medians. Spreads on the machines page show the 25th to 75th percentile. A result page ranks the result against the other configurations, each counted once, so one machine that publishes many runs does not move the ranking.

Memory type, speed and the number of installed modules are recorded but do not split configurations. A machine with one memory module runs its memory on a single channel, with half the bandwidth of a matched pair, and can build noticeably slower than the same CPU with two modules. The result page says so when it detects one.

The insights pages break results down by scenario:

- **How much faster is a faster machine?** shows each configuration's median per scenario and how many times as long as the fastest configuration it takes. Incremental builds depend more on single-core speed and the link than on core count, so the gap between two machines there can differ from their gap on a clean build.
- **Do more cores or more RAM help?** shows the threads each scenario keeps busy per configuration, and the peak memory each scenario needs across results.

The compare page lists the configurations and results of one suite version, so any two of them can be compared without a link.

## What a result contains

CPU model, core counts, maximum frequency and L3 cache size, total memory and swap, memory type, speed, form factor and how many module slots are filled, storage type and filesystem, machine vendor, model and form factor, OS name and version, kernel version, power and thermal state, the CPU frequency governor and energy preference on Linux, the toolchain and suite version, and the timings above. It contains no username, hostname, serial number, IP address or file path. The server does not log IP addresses. Rate limiting keeps counts per IP in memory only.
