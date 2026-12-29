# Hosted build comparison

The [second trial](https://github.com/ticoteam/runner-rust/actions/runs/52291457626) completed all five cold and restored pairs. Every pass ran 140 top-level tests with no failures or ignored tests. Both models, ten EveryState schedules and the expected negative controls ran on every pass. [Raw second trial](results/ci-trial-2.json) retains each of the 175 command records, phase timers, job metadata and summaries.

The [first trial](https://github.com/ticoteam/runner-rust/actions/runs/52290616842) had one complete pair. Pair 3 failed at cold tests. Pairs 1, 2 and 4 failed at warm tests. All four returned exit code 101. Subsequent phases of those passes were skipped. [Raw first trial](results/ci-trial-1.json) is deliberately separate. The initial capture suppressed failing test names. The second trial added sanitized failure names and line locations, and built a separate checkout of the exact same frozen source. The remaining uncertainty about intermittent failures matters even with the completed second trial.

## Conditions

The frozen revision `cbfee5d26cc622673965fdf6bc2a0630da5363e6` includes the Rust source at `d594fd8`. Workflow instrumentation was `8c9849e` for the second trial. The maintainer pushed to a trusted branch. Source and fixture checkouts used immutable refs. The second trial used standard GitHub-hosted ubuntu-24.04 x86_64 workers, image 20261129.29.1, 4 logical cores, 16,078,388–16,367,500 KiB RAM and rustc 1.100.1 (20ddd0171 2026-11-25). Cargo used the default development and release settings with release debuginfo stripped. [Flags and procedure](measurement.md) describe the frozen lockfile, source edit and assertions. The compiler came preinstalled. Bootstrap installation is skipped. Compiler initialization below measures invoking the preinstalled tools.

## Rewrite timings

Values are median [minimum, maximum] over five rounds, in seconds except bytes. The dash denotes a stage that applies to the other pass. The restored pass uses the same worker and a local compressed snapshot. There was no network cache download. The clean debug and release builds start from empty profile directories on cold workers. The edit triggers a rebuild of the existing artifacts. Release recompilation uses Cargo's default policy. The CI binary and the example workload binary came from different Cargo invocations and have slightly different sizes.

| Phase | Cold | Restored |
| --- | ---: | ---: |
| compiler_init | 0.850 [0.634, 5.408] | 0.024 [0.018, 0.133] |
| fetch | 2.306 [2.149, 2.912] | 0.200 [0.090, 0.354] |
| build_debug | 44.374 [29.931, 47.223] | 0.209 [0.088, 0.306] |
| build_release | 82.816 [67.651, 116.272] | 0.189 [0.090, 0.759] |
| verify_original | 0.004 [0.003, 0.005] | 0.004 [0.003, 0.005] |
| check | 12.004 [10.770, 19.047] | 0.090 [0.078, 0.128] |
| noop_check | 0.091 [0.077, 0.130] | 0.090 [0.083, 0.128] |
| tests | 20.756 [19.353, 23.775] | 16.066 [9.982, 17.119] |
| proof_setup | 2.646 [2.027, 5.818] | 0.339 [0.299, 0.520] |
| proofs | 0.618 [0.556, 0.859] | 0.608 [0.557, 0.949] |
| archive | 9.415 [6.842, 12.934] | — |
| discard | — | 1.667 [0.386, 2.412] |
| restore | — | 5.608 [4.866, 7.988] |
| behavior_edit | 0.000275 [0.000154, 0.083931] | 0.000245 [0.000108, 0.004875] |
| rebuild_debug | 6.385 [5.245, 9.080] | 6.307 [5.015, 9.350] |
| rebuild_release | 21.723 [16.877, 28.755] | 21.598 [16.492, 29.180] |
| verify_edit | 0.004 [0.003, 0.005] | 0.004 [0.003, 0.005] |
| restore_source | 0.000213 [0.000149, 0.000260] | 0.000214 [0.000092, 0.000323] |
| pass_elapsed | 211.426 [163.864, 266.090] | 53.605 [49.747, 58.467] |
| release_bytes | 14394304 [14391440, 14394672] | 14394304 [14391440, 14394672] |
| archive_bytes | 783405474 [783388032, 785110696] | — |

Each pair shares one queue and one push. The queue median was 3 s [3, 4]. The runner median was 275 s [222, 335]. Push to paired job completion took 281 s [227, 341]. These exclude the separate report job. Billed time, monetary cost and bootstrap installation duration are unknown.

| Pair | Queue s | Runner s | Push to result s |
| --- | ---: | ---: | ---: |
| [1](https://github.com/ticoteam/runner-rust/actions/runs/52291457626/job/161715780249) | 3 | 222 | 227 |
| [2](https://github.com/ticoteam/runner-rust/actions/runs/52291457626/job/161715780371) | 4 | 335 | 341 |
| [3](https://github.com/ticoteam/runner-rust/actions/runs/52291457626/job/161715780555) | 3 | 328 | 333 |
| [4](https://github.com/ticoteam/runner-rust/actions/runs/52291457626/job/161715780405) | 3 | 236 | 241 |
| [5](https://github.com/ticoteam/runner-rust/actions/runs/52291457626/job/161715779792) | 4 | 275 | 281 |

## Independent original Rust baseline

The coordinator ran [five original pairs](https://github.com/ticoteam/runner-rust/actions/runs/52289906021) at Tico `c4cf6bd11319fd042c6d2156ad8bdc991ba35327` on the same hosted worker class. These data use the corrected restored-directory experiment. [Raw original times](results/original-build.json) include user and system CPU and single-process peak RSS. The original selected replay and schedule checks and its CLI edit differ from the rewrite's complete synthetic suite and synthetic provider response edit. Different functionality, dependencies, source paths, build artifacts and tests limit comparisons. Each cell is median [minimum, maximum] seconds.

| Phase | Cold | Restored |
| --- | ---: | ---: |
| fetch | 1.93 [1.61, 2.85] | 0.25 [0.13, 0.41] |
| debug | 58.98 [47.06, 69.37] | 0.11 [0.09, 0.15] |
| release | 172.64 [135.34, 208.60] | 0.10 [0.08, 0.13] |
| check | 39.57 [29.58, 42.55] | 0.09 [0.07, 0.11] |
| noop_check | 0.09 [0.07, 0.11] | 0.09 [0.07, 0.11] |
| replay_and_traces | 79.64 [58.79, 83.79] | 10.12 [9.98, 10.57] |
| archive | 5.55 [4.00, 7.65] | — |
| edit_debug | 29.18 [21.07, 33.66] | 29.68 [20.94, 32.28] |
| edit_release | 111.41 [85.19, 133.30] | 109.66 [85.35, 133.11] |
| discard | — | 1.63 [1.24, 1.89] |
| restore | — | 2.67 [2.23, 3.63] |

## Process resources

The [frozen verification job](https://github.com/ticoteam/runner-rust/actions/runs/52290616839) captured each check individually once. Its [raw control](results/verify-baseline.json) records the expected test process exit 7 and all six successful commands. The tables below give elapsed, user and system CPU seconds. Cores are CPU seconds divided by elapsed time. Peak RSS is the largest single process reported by Linux wait4, including waited children. It cannot estimate aggregate concurrent memory. I/O uses kernel block counters. The test process includes compiler work, test children and synthetic helpers.

| Process | Wall s | User s | System s | Cores | Peak KiB | In / out blocks | Voluntary / involuntary switches |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| build | 34.708 | 68.865 | 13.702 | 2.379 | 655224 | 803352 / 2824408 | 21736 / 16613 |
| tests | 18.807 | 33.269 | 7.750 | 2.181 | 576920 | 16984 / 4200952 | 25721 / 12557 |
| inventory | 0.270 | 0.266 | 0.004 | 0.999 | 15252 | 0 / 800 | 15 / 1 |
| proof_setup | 0.841 | 0.399 | 0.201 | 0.713 | 125700 | 124384 / 81576 | 6730 / 11 |
| proofs | 0.544 | 0.324 | 0.226 | 1.010 | 47272 | 88 / 64 | 624 / 78 |
| clippy | 12.094 | 30.456 | 6.898 | 3.089 | 420088 | 25456 / 185536 | 3226 / 7947 |

The next table uses per-column medians across all five pairs. Each command was timed by wait4. The stage timings above also include orchestration. Raw records preserve individual ranges, exit codes and the separate cold and restored clock intervals. Python source replacement and timestamp restoration have only elapsed phase measurements.

| Process | Wall s | User s | System s | Cores | Peak KiB | In / out blocks | Voluntary / involuntary switches |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold.compiler_init.rustc | 0.187 | 0.006 | 0.028 | 0.167 | 26936 | 84032 / 8 | 425 / 0 |
| cold.compiler_init.cargo | 0.629 | 0.003 | 0.011 | 0.028 | 14648 | 22480 / 8 | 127 / 1 |
| cold.fetch | 2.305 | 0.501 | 0.631 | 0.473 | 172416 | 27208 / 311080 | 953 / 22 |
| cold.build_debug | 44.374 | 83.206 | 12.839 | 2.812 | 659388 | 754464 / 2515448 | 20574 / 18133 |
| cold.build_release | 82.815 | 249.030 | 14.786 | 3.150 | 602508 | 29264 / 1192008 | 15272 / 38086 |
| cold.verify_original.debug | 0.002 | 0.000 | 0.002 | 0.940 | 14648 | 0 / 8 | 1 / 0 |
| cold.verify_original.release | 0.001 | 0.000 | 0.001 | 0.931 | 14648 | 0 / 8 | 1 / 0 |
| cold.check | 12.004 | 36.158 | 7.358 | 3.422 | 404332 | 4176 / 184848 | 2823 / 7170 |
| cold.noop_check | 0.091 | 0.058 | 0.047 | 1.009 | 58740 | 0 / 0 | 183 / 2 |
| cold.tests | 20.756 | 40.497 | 8.230 | 2.277 | 576292 | 12840 / 4202120 | 25261 / 12705 |
| cold.proof_setup | 2.645 | 0.551 | 0.224 | 0.276 | 124796 | 124328 / 81584 | 6550 / 10 |
| cold.proofs | 0.618 | 0.425 | 0.245 | 1.006 | 47264 | 88 / 72 | 562 / 105 |
| cold.archive | 9.414 | 9.886 | 2.242 | 1.319 | 52688 | 0 / 1530096 | 64899 / 77 |
| cold.rebuild_debug | 6.384 | 11.109 | 1.180 | 1.848 | 658500 | 0 / 543768 | 898 / 384 |
| cold.rebuild_release | 21.723 | 68.862 | 1.451 | 3.210 | 602428 | 0 / 95976 | 928 / 9402 |
| cold.verify_edit.debug | 0.002 | 0.001 | 0.001 | 0.949 | 14648 | 0 / 8 | 1 / 0 |
| cold.verify_edit.release | 0.001 | 0.000 | 0.001 | 0.940 | 14648 | 0 / 8 | 1 / 0 |
| warm.discard | 1.667 | 0.048 | 0.725 | 0.676 | 14648 | 0 / 0 | 12674 / 74 |
| warm.restore | 5.607 | 3.371 | 4.220 | 1.273 | 14648 | 0 / 6458376 | 287421 / 1474 |
| warm.compiler_init.rustc | 0.014 | 0.006 | 0.007 | 1.019 | 29292 | 0 / 8 | 12 / 1 |
| warm.compiler_init.cargo | 0.009 | 0.003 | 0.006 | 1.017 | 14648 | 0 / 8 | 13 / 1 |
| warm.fetch | 0.199 | 0.048 | 0.044 | 0.401 | 56444 | 0 / 8 | 189 / 1 |
| warm.build_debug | 0.208 | 0.060 | 0.037 | 0.583 | 58448 | 0 / 16 | 186 / 3 |
| warm.build_release | 0.189 | 0.061 | 0.045 | 0.421 | 58716 | 0 / 16 | 187 / 2 |
| warm.verify_original.debug | 0.002 | 0.001 | 0.001 | 0.952 | 14648 | 0 / 8 | 1 / 0 |
| warm.verify_original.release | 0.001 | 0.000 | 0.001 | 0.943 | 14648 | 0 / 8 | 1 / 0 |
| warm.check | 0.090 | 0.063 | 0.041 | 1.010 | 58644 | 0 / 0 | 184 / 1 |
| warm.noop_check | 0.090 | 0.068 | 0.037 | 1.009 | 58836 | 0 / 0 | 184 / 2 |
| warm.tests | 16.066 | 1.763 | 1.294 | 0.169 | 59220 | 0 / 107184 | 17422 / 1506 |
| warm.proof_setup | 0.339 | 0.345 | 0.105 | 1.218 | 125284 | 0 / 54008 | 3901 / 14 |
| warm.proofs | 0.608 | 0.432 | 0.239 | 1.010 | 47272 | 0 / 72 | 573 / 97 |
| warm.rebuild_debug | 6.306 | 11.096 | 1.174 | 1.876 | 654788 | 0 / 543768 | 878 / 500 |
| warm.rebuild_release | 21.597 | 68.832 | 1.427 | 3.207 | 599860 | 0 / 95976 | 920 / 7997 |
| warm.verify_edit.debug | 0.002 | 0.000 | 0.002 | 0.943 | 14648 | 0 / 8 | 1 / 0 |
| warm.verify_edit.release | 0.002 | 0.000 | 0.001 | 0.934 | 14648 | 0 / 8 | 1 / 0 |

See [runtime resources](runtime.md) for application throughput, idle and adapter costs. [First retry run](results/verify-retry.json) and [SQLite correction](results/verify-db-fix.json) preserve the separate regression measurements.

## Later development checkpoint

The [independent five-pair run](https://github.com/ticoteam/runner-rust/actions/runs/52326060081) on 88d0a14 used db6270b instrumentation. Each pass had 564 passing tests. The [per-phase wall, CPU and peak RSS tables](results/ci-checkpoint.md) and [raw command and stage records](results/ci-checkpoint.json) include all five pairs and the [procedure](measurement.md) describes the pre-edit archive. No trial was dropped. No checkpoint results enter the frozen tables above.

| Median of five | Cold | Restored |
| --- | ---: | ---: |
| Debug build, s | 53.905 | 0.126 |
| Release build, s | 111.197 | 0.120 |
| Tests, s | 154.666 | 89.596 |
| Proofs, s | 0.699 | 0.640 |
| Debug rebuild after edit, s | 17.252 | 15.907 |
| Release rebuild after edit, s | 53.991 | 48.961 |
| Pass elapsed, s | 436.363 | 211.707 |
| Debug bytes | 187,975,072 | 187,975,072 |
| Release bytes | 22,379,984 | 22,379,984 |

The worker restored the same job’s snapshot before changing the source. Median archive, discard and restore times were 35.360, 3.027 and 43.428 s. Each worker had four logical x64 cores, 16,078,392–16,367,500 KiB RAM, image 20261129.29.1 and rustc 1.100.1. Median queue time was 3 s, median pair job duration 651 s and median push to pair completion 656 s. The workflow including reporting took 812 s from creation. Billed time and cost are unknown.
