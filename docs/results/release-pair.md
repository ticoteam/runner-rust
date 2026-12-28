# Release profile trial on the four-hour source

On both workers thin LTO with symbol stripping produced a 17.75 MB binary, about 20.7% smaller than the 22.37 MB default. Clean builds took 7.55 and 9.32 seconds longer. After one edit the cost increased by 24.46 and 17.30 seconds. Peak single-process RSS fell slightly. This trial compares two combinations. It cannot assign the change separately to stripping and link-time optimization. It has only one pair per processor and order, and measures no runtime speedup.

[Run 52372591957](https://github.com/ticoteam/runner-rust/actions/runs/52372591957) used [driver a1c1ce0](https://github.com/ticoteam/runner-rust/blob/a1c1ce0/scripts/release_pair.py) with source [88d0a14](https://github.com/ticoteam/runner-rust/tree/88d0a149579bd153065937329df201df785daced). It leaves the [four-hour series](ci-checkpoint.md) and release defaults unchanged. The [raw measurements](release-pair.json) retain user and system CPU separately, wait4 counts, wall time, I/O, context switches, exit codes and verification results for all four builds and four rebuilds. All original and edited replies passed.

| Worker | Order | Profile | Phase | Wall s | CPU s | Max RSS KiB | Binary bytes |
|---|---|---|---|---:|---:|---:|---:|
| 1 | 1 | default | build | 154.958 | 476.526 | 1143540 | 22372504 |
| 1 | 1 | default | rebuild | 63.122 | 199.521 | 1139464 | 22373656 |
| 1 | 2 | thin | build | 162.504 | 498.108 | 1130272 | 17750136 |
| 1 | 2 | thin | rebuild | 87.585 | 297.163 | 1130472 | 17750136 |
| 2 | 1 | thin | build | 133.295 | 402.835 | 1132416 | 17750136 |
| 2 | 1 | thin | rebuild | 71.061 | 245.087 | 1135136 | 17750136 |
| 2 | 2 | default | build | 123.977 | 396.473 | 1144400 | 22372496 |
| 2 | 2 | default | rebuild | 53.759 | 170.434 | 1142360 | 22373792 |

Each GitHub-hosted Ubuntu 24.04 x64 VM had four logical cores, about 15.6 GiB and rustc and Cargo 1.100.1. Worker 1 used an AMD EPYC 7763 and worker 2 an Intel Xeon Platinum 8573C. CPU sums user and system time including waited children. Max RSS is the largest individual process, so simultaneous memory use can be higher.

## Reproduction

The [workflow](../../.github/workflows/release-pair.yml) runs on a trusted development push changing `.github/release-pair`. It checks out the frozen source separately from the scripts, initializes a fresh Cargo home per VM and fetches dependencies once. Each profile gets an empty target directory. The second profile shares registry and OS caches with the first. There is no restored build snapshot or forced filesystem cache flush.

The default uses `cargo build --frozen --release` with the source manifest's `strip = "debuginfo"` and Cargo's default release LTO setting. The other invocation adds `--config 'profile.release.lto="thin"' --config profile.release.strip=true`. The harness checks the Claude synthetic reply, changes the same source literal as the earlier study, rebuilds in the same target directory, verifies the edited reply and restores the source bytes and timestamps before switching profile. No debug build or test suite is included in these times.
