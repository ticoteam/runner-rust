# Rebuild time and test binaries

This note asks whether merging the integration test binaries, or another manifest change, can shorten the 102.7 s rebuild after an edit. It uses the five completed pairs at [c10612f](results/ci-checkpoint-c10612f-1.md) and a reading of the scripts. No new build, test or measurement was run for it, and no manifest or test layout changed.

## What the 102.7 s contains

`edit_and_rebuild` in [measure.py](../scripts/measure.py) changes one string in `src/synthetic.rs`, then runs `cargo build --frozen` and `cargo build --frozen --release`. Neither command builds a test.

| Warm median | Wall s | CPU s | Mean cores |
| --- | ---: | ---: | ---: |
| Debug rebuild | 23.6 | 41.4 | 1.77 |
| Release rebuild | 79.1 | 234.0 | 3.05 |
| Tests, already built | 243.8 | 101.0 | 0.41 |

**Merging test binaries cannot change the 102.7 s.** The release build is 77% of it. Release builds are not incremental by default, so any edit recompiles the whole library of about 72,000 lines.

## What merging would affect

The cold test command took 391.5 s and the restored one 243.8 s. The 148 s difference is an upper bound for compiling and linking everything the test command adds, not only the 168 files directly under `tests/`. Merging could save part of that and some snapshot space. It has costs:

- [coverage.py](../scripts/coverage.py) identifies a result by the target in Cargo's `Running tests/name.rs (...)` line and the last segment of the test name. In one binary, every test has the same target and equal names in different files become ambiguous. `parse_results` would have to keep the module path, `target_id` would have to map each file to it, and `scripts/test_coverage.py` would need matching cases. The 834 `relate` calls name source files, so they could stay if that mapping is right.
- Each binary is now its own process. Merged tests would share library statics such as the flight recorder registry, the relay body budget and the skill fetch gates, along with signal handlers and child reaping. Those tests need review before they share a process.
- Workflows and documents select tests with `--test name`. Those commands would change.

The restored tests use 0.41 cores on average because Cargo runs one binary at a time and most of them wait on timers and children. Running several existing binaries at once could shorten those 243.8 s while keeping process isolation. The runner must print each binary's output as one block after its `Running` line, because `coverage.py` relies on that boundary. Tests with short real-time limits may fail under the extra load, so start with two at a time and compare failures.

## Options for the rebuild itself

| Option | Possible effect | Risk | Lock file |
| --- | --- | --- | --- |
| `--config profile.release.incremental=true` | Could reuse unchanged code in the 79.1 s part | Cargo then defaults to 256 codegen units, which can slow the binary. The cache grows. | Unchanged |
| Split stable modules into workspace members | An edit recompiles only its own member and those that depend on it | Large change to visibility and module boundaries | Must be regenerated, so `--locked` and `--frozen` fail until then |
| Move the edited fixture out of the library | Shortens this benchmark only | Hides the cost of ordinary edits | Unchanged |

The first is the cheapest trial. [release_pair.py](../scripts/release_pair.py) already times a clean build and a rebuild with extra `--config` arguments. A third treatment there would measure build time. Compare the pace and turn workloads as well before changing the default, because users run the release binary and only developers wait for its rebuild.
