# Rust CI [run 52326060081](https://github.com/ticoteam/runner-rust/actions/runs/52326060081/attempts/1)

**Complete pairs 5/5** · Attempt 1 · Source `88d0a149579bd153065937329df201df785daced` · Instrumentation `db6270bb6b18287f4239caf7afdad6124adc9952`

GitHub-hosted ubuntu-24.04 · x86_64 · 4 logical cores · Image 20261129.29.1

`rustc 1.100.1 (20ddd0171 2026-11-25)` · `cargo 1.100.1 (3acc79c0c 2026-11-05)` · Compiler installation skipped.

Cargo flags `{"build": ["--frozen"], "check": ["--frozen", "--all-targets"], "optimized": ["--frozen", "--release"], "test": ["--frozen", "--all-targets", "--no-fail-fast"]}`

## Pair outcomes and job timings

| Round | Job | Cold | Warm | Included | Queue s | Runner s | Push to result s | Billed s |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| [1](https://github.com/ticoteam/runner-rust/actions/runs/52326060081/job/161832759460) | success | complete | complete | yes | 2.0 | 651.0 | 656.0 | unknown |
| [2](https://github.com/ticoteam/runner-rust/actions/runs/52326060081/job/161832760395) | success | complete | complete | yes | 3.0 | 618.0 | 624.0 | unknown |
| [3](https://github.com/ticoteam/runner-rust/actions/runs/52326060081/job/161832760962) | success | complete | complete | yes | 3.0 | 771.0 | 777.0 | unknown |
| [4](https://github.com/ticoteam/runner-rust/actions/runs/52326060081/job/161832760323) | success | complete | complete | yes | 3.0 | 798.0 | 804.0 | unknown |
| [5](https://github.com/ticoteam/runner-rust/actions/runs/52326060081/job/161832760383) | success | complete | complete | yes | 3.0 | 640.0 | 646.0 | unknown |


| Round | RAM KiB | Free bytes | Cold passed / ignored | Warm passed / ignored |
| --- | --- | --- | --- | --- |
| 1 | 16367500 | 91073925120 | 564 / 0 | 564 / 0 |
| 2 | 16367500 | 91068723200 | 564 / 0 | 564 / 0 |
| 3 | 16367500 | 91074113536 | 564 / 0 | 564 / 0 |
| 4 | 16367500 | 91076190208 | 564 / 0 | 564 / 0 |
| 5 | 16078392 | 94513553408 | 564 / 0 | 564 / 0 |

## Command failures

No failed commands recorded.

## Controls

No separate resource controls recorded.

Original and edited reply assertions and proof checks are timed below. Individual proof control outcomes are unavailable.

## Complete pair measurements

Each statistic is median [min, max]. Missing observations contribute no samples. Only complete pairs from this attempt contribute. The cold pass starts with empty Cargo directories. The warm pass restores a local compressed snapshot on the same worker.

### Stage timers, sizes and job times

Stage seconds include orchestration. Pass elapsed uses UTC timestamps. Queue, runner, push to pair completion and billing apply once per job. Cost is unknown.

| Metric | n | Median [min, max] |
| --- | --- | --- |
| cold.compiler_init (s) | 5 | 0.795057 [0.203122, 4.731232] |
| cold.fetch (s) | 5 | 2.016324 [1.767132, 2.912939] |
| cold.build_debug (s) | 5 | 53.904809 [43.990001, 59.401706] |
| cold.build_release (s) | 5 | 111.196684 [100.268448, 159.933732] |
| cold.verify_original (s) | 5 | 0.004542 [0.003753, 0.005244] |
| cold.check (s) | 5 | 19.100877 [18.585974, 29.429154] |
| cold.noop_check (s) | 5 | 0.11199 [0.101366, 0.16214] |
| cold.tests (s) | 5 | 154.665943 [141.270287, 175.0035] |
| cold.proof_setup (s) | 5 | 1.282487 [1.024467, 3.249504] |
| cold.proofs (s) | 5 | 0.699125 [0.595536, 0.86195] |
| cold.archive (s) | 5 | 35.359913 [26.732113, 46.554293] |
| cold.behavior_edit (s) | 5 | 0.000318 [0.000271, 0.008012] |
| cold.rebuild_debug (s) | 5 | 17.251799 [14.603163, 21.280949] |
| cold.rebuild_release (s) | 5 | 53.991184 [43.697816, 66.814352] |
| cold.verify_edit (s) | 5 | 0.004691 [0.003751, 0.005339] |
| cold.restore_source (s) | 5 | 0.000252 [0.000107, 0.000293] |
| cold.pass_elapsed (s) | 5 | 436.363 [405.656, 563.894] |
| cold.debug_bytes | 5 | 187975072 [187975072, 187975072] |
| cold.release_bytes | 5 | 22379984 [22379552, 22380312] |
| cold.archive_bytes | 5 | 2701817748 [2701766021, 2704604798] |
| warm.discard (s) | 5 | 3.027342 [1.024855, 3.849688] |
| warm.restore (s) | 5 | 43.427551 [33.840998, 55.03623] |
| warm.compiler_init (s) | 5 | 0.022861 [0.016929, 0.028034] |
| warm.fetch (s) | 5 | 0.43339 [0.124835, 0.832764] |
| warm.build_debug (s) | 5 | 0.126331 [0.098696, 0.139211] |
| warm.build_release (s) | 5 | 0.119886 [0.090237, 0.143892] |
| warm.verify_original (s) | 5 | 0.005032 [0.004086, 0.008363] |
| warm.check (s) | 5 | 0.130685 [0.102866, 0.192959] |
| warm.noop_check (s) | 5 | 0.119011 [0.10136, 0.164757] |
| warm.tests (s) | 5 | 89.595736 [82.993433, 90.642132] |
| warm.proof_setup (s) | 5 | 0.654573 [0.545497, 0.820843] |
| warm.proofs (s) | 5 | 0.640075 [0.586245, 0.901236] |
| warm.behavior_edit (s) | 5 | 0.000269 [0.000135, 0.000372] |
| warm.rebuild_debug (s) | 5 | 15.906559 [13.692125, 23.168888] |
| warm.rebuild_release (s) | 5 | 48.961459 [41.895648, 68.892571] |
| warm.verify_edit (s) | 5 | 0.004919 [0.003623, 0.005681] |
| warm.restore_source (s) | 5 | 0.000282 [0.000097, 0.000327] |
| warm.pass_elapsed (s) | 5 | 211.707 [193.019, 221.193] |
| warm.debug_bytes | 5 | 187975072 [187975072, 187975072] |
| warm.release_bytes | 5 | 22379984 [22379552, 22380312] |
| worker.free_bytes | 5 | 91074113536 [91068723200, 94513553408] |
| job.queue (s) | 5 | 3 [2, 3] |
| job.runner (s) | 5 | 651 [618, 798] |
| job.push_to_result (s) | 5 | 656 [624, 804] |
| job.billed (s) | 0 | unknown |

### Command resources

CPU seconds sum user and system time. Average cores equal CPU seconds divided by command elapsed seconds per observation. Peak RSS is the largest individual process reported by Linux wait4.

| Phase | n | Elapsed s | CPU s | Average cores | Peak RSS KiB |
| --- | --- | --- | --- | --- | --- |
| cold.compiler_init.rustc | 5 | 0.196908 [0.154807, 4.027482] | 0.032878 [0.024986, 0.034322] | 0.161401 [0.008522, 0.197902] | 27016 [26948, 27204] |
| cold.compiler_init.cargo | 5 | 0.57968 [0.047709, 0.703228] | 0.012198 [0.012111, 0.018144] | 0.029094 [0.017346, 0.255547] | 14692 [14616, 14756] |
| cold.fetch | 5 | 2.016065 [1.766859, 2.912681] | 1.219944 [0.856612, 1.578922] | 0.547296 [0.444583, 0.690459] | 172540 [169732, 179020] |
| cold.build_debug | 5 | 53.904576 [43.989735, 59.401451] | 115.759129 [106.719521, 168.413099] | 2.631503 [2.058124, 2.835168] | 1475740 [1436416, 1509052] |
| cold.build_release | 5 | 111.19648 [100.268207, 159.933481] | 353.573321 [319.429185, 500.894487] | 3.175428 [3.131893, 3.185747] | 1143376 [1140672, 1145468] |
| cold.verify_original.debug | 5 | 0.002534 [0.002071, 0.002907] | 0.002424 [0.001964, 0.002761] | 0.950611 [0.948212, 0.957976] | 14692 [14616, 14756] |
| cold.verify_original.release | 5 | 0.001505 [0.001274, 0.001757] | 0.001428 [0.001172, 0.001649] | 0.938562 [0.919851, 0.94862] | 14692 [14616, 14756] |
| cold.check | 5 | 19.100664 [18.585779, 29.428945] | 62.807819 [60.785036, 96.220233] | 3.278503 [3.269578, 3.289313] | 788296 [787752, 790148] |
| cold.noop_check | 5 | 0.111729 [0.101139, 0.161901] | 0.112647 [0.101896, 0.164032] | 1.00822 [1.007488, 1.013165] | 63224 [63000, 63392] |
| cold.tests | 5 | 154.66493 [141.269478, 175.002397] | 281.497291 [252.860381, 379.831058] | 1.850318 [1.707137, 2.170433] | 1111852 [1110604, 1113216] |
| cold.proof_setup | 5 | 1.28222 [1.02423, 3.249291] | 0.724551 [0.637226, 1.054542] | 0.665122 [0.219724, 0.822435] | 124216 [123848, 124556] |
| cold.proofs | 5 | 0.698748 [0.595235, 0.861538] | 0.706913 [0.591221, 0.864763] | 1.003743 [0.993256, 1.011685] | 47276 [47232, 47300] |
| cold.archive | 5 | 35.35966 [26.731861, 46.554018] | 45.168954 [34.902368, 66.934692] | 1.321096 [1.277415, 1.449973] | 52708 [52660, 52884] |
| cold.rebuild_debug | 5 | 17.251547 [14.602945, 21.28071] | 29.783673 [23.86022, 37.269509] | 1.751328 [1.633932, 1.793313] | 1472256 [1431900, 1502432] |
| cold.rebuild_release | 5 | 53.990918 [43.697587, 66.814091] | 156.594765 [130.052234, 208.214491] | 3.027285 [2.858591, 3.15848] | 1142364 [1132664, 1143800] |
| cold.verify_edit.debug | 5 | 0.002633 [0.00207, 0.002977] | 0.002491 [0.001948, 0.002848] | 0.95422 [0.941018, 0.95676] | 14744 [14692, 14808] |
| cold.verify_edit.release | 5 | 0.001542 [0.001287, 0.001811] | 0.001454 [0.001204, 0.001704] | 0.941911 [0.935741, 0.947991] | 14744 [14692, 14808] |
| warm.discard | 5 | 3.027125 [1.024678, 3.849514] | 1.967782 [0.969111, 2.380524] | 0.771642 [0.511177, 0.945771] | 14744 [14692, 14808] |
| warm.restore | 5 | 43.427195 [33.840591, 55.035853] | 28.35422 [23.168036, 40.832345] | 0.533491 [0.514541, 1.206609] | 14744 [14692, 14808] |
| warm.compiler_init.rustc | 5 | 0.013071 [0.009853, 0.017186] | 0.013273 [0.010085, 0.017449] | 1.015415 [1.012838, 1.023564] | 29280 [29160, 29400] |
| warm.compiler_init.cargo | 5 | 0.01029 [0.006699, 0.011197] | 0.00871 [0.006614, 0.010651] | 1.008374 [0.724379, 1.012936] | 14744 [14692, 14808] |
| warm.fetch | 5 | 0.433184 [0.1246, 0.832518] | 0.08866 [0.08401, 0.146044] | 0.197392 [0.106496, 0.95935] | 59120 [58784, 59332] |
| warm.build_debug | 5 | 0.126091 [0.09847, 0.138976] | 0.103376 [0.089498, 0.139969] | 0.908889 [0.778516, 1.008459] | 61176 [60956, 61524] |
| warm.build_release | 5 | 0.119624 [0.090005, 0.143628] | 0.105651 [0.08937, 0.140552] | 0.992942 [0.883189, 1.008692] | 61372 [61088, 61452] |
| warm.verify_original.debug | 5 | 0.002887 [0.002268, 0.00326] | 0.002772 [0.002156, 0.003123] | 0.957976 [0.950708, 0.960757] | 14756 [14692, 14820] |
| warm.verify_original.release | 5 | 0.001685 [0.001351, 0.004701] | 0.001606 [0.001222, 0.002406] | 0.926602 [0.511796, 0.952878] | 14756 [14692, 14820] |
| warm.check | 5 | 0.130515 [0.102677, 0.192729] | 0.119433 [0.10362, 0.174495] | 1.00578 [0.860571, 1.00918] | 63264 [63044, 63576] |
| warm.noop_check | 5 | 0.118752 [0.10113, 0.164486] | 0.11982 [0.102036, 0.165676] | 1.00896 [1.007237, 1.013135] | 63440 [63104, 63784] |
| warm.tests | 5 | 89.594929 [82.992927, 90.64124] | 29.671347 [23.080579, 41.673598] | 0.327349 [0.278103, 0.466259] | 63844 [63628, 64116] |
| warm.proof_setup | 5 | 0.654374 [0.545272, 0.820608] | 0.427884 [0.40499, 0.682929] | 0.74273 [0.653883, 0.832223] | 124916 [124516, 125132] |
| warm.proofs | 5 | 0.639783 [0.585981, 0.900933] | 0.639569 [0.591445, 0.902282] | 1.005689 [0.999665, 1.009325] | 47288 [47240, 47296] |
| warm.rebuild_debug | 5 | 15.906313 [13.691915, 23.168675] | 27.681147 [24.361173, 39.263157] | 1.747724 [1.694666, 1.808723] | 1468428 [1421260, 1495920] |
| warm.rebuild_release | 5 | 48.961196 [41.895414, 68.892249] | 153.342281 [129.84122, 214.21873] | 3.109475 [3.040349, 3.158546] | 1140444 [1131668, 1145828] |
| warm.verify_edit.debug | 5 | 0.002669 [0.002016, 0.003117] | 0.002539 [0.001902, 0.002946] | 0.950652 [0.943393, 0.95251] | 14756 [14692, 14820] |
| warm.verify_edit.release | 5 | 0.001676 [0.001213, 0.001912] | 0.00158 [0.001124, 0.00179] | 0.936392 [0.926378, 0.948234] | 14756 [14692, 14820] |
