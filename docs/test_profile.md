# Test debug information and snapshot size

[Run 52330248864](https://github.com/ticoteam/runner-rust/actions/runs/52330248864) ran on one standard GitHub-hosted Ubuntu 24.04 x64 worker on 2026-12-28, 15:51–16:14 UTC. The comparison used the [88d0a14 source](https://github.com/ticoteam/runner-rust/tree/88d0a149579bd153065937329df201df785daced), [3d1e90d harness](https://github.com/ticoteam/runner-rust/blob/3d1e90d5f4115bf02e9973d08160f81760205e3d/scripts/measure.py) and [dedicated workflow](../.github/workflows/test-profile.yml). This experiment remains separate from the [five pairs at that revision](results/ci-checkpoint.md) and the earlier freeze. No Cargo profile default changed.

One ordered pair per treatment. The runner used image 20261129.29.1, four logical cores, 16,367,500 KiB RAM, rustc 1.100.1 (20ddd0171) and Cargo 1.100.1 (3acc79c0c). The compiler was preinstalled. The default profile ran first. The second pair set `CARGO_PROFILE_TEST_DEBUG=0` only around `cargo test --frozen --all-targets --no-fail-fast`. Any additional dependency compilation counts in that phase. All assertions and separate test binaries were retained.

| Test command | Wall s | User s | System s | CPU s | Mean cores | Max RSS KiB | Passed | Ignored |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Default cold | 163.843 | 252.646 | 62.031 | 314.677 | 1.92 | 1,112,772 | 564 | 0 |
| Reduced cold | 167.905 | 257.645 | 63.991 | 321.636 | 1.92 | 1,016,888 | 564 | 0 |
| Default restored | 92.893 | 14.008 | 20.861 | 34.869 | 0.38 | 64,836 | 564 | 0 |
| Reduced restored | 94.509 | 13.446 | 21.180 | 34.626 | 0.37 | 64,860 | 564 | 0 |

| Treatment | Compressed bytes | Pack s | Discard s | Restore s | Cold pass s | Restored pass s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Default | 2,701,798,120 | 37.386 | 4.927 | 51.732 | 477.847 | 227.605 |
| Reduced | 879,630,765 | 10.753 | 2.780 | 7.625 | 460.004 | 182.299 |

The cold pass begins with independent empty Cargo directories. Debug and release builds and all-target checks precede tests. The local compressed snapshot contains the Cargo home, target and npm cache after tests and proof work, before the single behavior edit. The restored pass discards those directories and unpacks its own archive on the same worker. It verifies the original binaries, then repeats the edit and rebuilds. There is no cache service or network transfer in the archive timings.

The archive was 67.4% smaller. Tests themselves took 4.062 s longer cold and 1.616 s longer restored. Restored release build time also rose from 0.173 to 2.023 s with roughly 0.12 CPU seconds in both runs. Debug size was 187,975,072 bytes in both pairs. Release sizes differed at 22,379,896 and 22,376,616 bytes even though both release builds preceded the test setting and used the same flags. The cause is unknown. Each pair retained its own sizes after restore.

The [70 command records and four passes](results/ci-profile.json) include stage timers, flags, sizes, timestamps, CPU, I/O blocks, context switches and exit codes. All measured commands returned zero. Linux wait4 includes waited child CPU and the maximum single-process RSS. Concurrent process memory is not summed. The full pass durations use UTC timestamps and include orchestration. Billing and exact cost are unknown. Order, OS cache state and host variation remain confounders. This is evidence for a smaller local snapshot on this worker. Repeated order-balanced trials and a separate check of debugger usability would be needed before recommending a default change.

## Current default

The manifest now sets `debug = "line-tables-only"` for the development profile, which tests inherit, and no debug information for dependencies. This is a different treatment from the zero-debug pair above. Its snapshot size and timings have not been measured, and earlier captures used Cargo's full default. Panic locations do not depend on this setting. Backtraces keep file and line numbers for this package. Set `CARGO_PROFILE_DEV_DEBUG=full` to inspect its local variables in a debugger.
