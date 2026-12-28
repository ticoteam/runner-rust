# Rust CI [run 52390653138](https://github.com/ticoteam/runner-rust/actions/runs/52390653138/attempts/1)

**Complete pairs 4/5** · Attempt 1 · Source `71b658e3f9392f6f5db1cf47abe3b22cb4c05676` · Instrumentation `71b658e3f9392f6f5db1cf47abe3b22cb4c05676`

GitHub-hosted ubuntu-24.04 · x86_64 · 4 logical cores · Image 20261129.29.1

`rustc 1.100.1 (20ddd0171 2026-11-25)` · `cargo 1.100.1 (3acc79c0c 2026-11-05)` · Compiler installation skipped.

Cargo flags `{"build": ["--frozen"], "check": ["--frozen", "--all-targets"], "initial_debug": ["--frozen", "--message-format=json"], "initial_release": ["--frozen", "--release", "--message-format=json"], "noop_release": ["--frozen", "--release", "--message-format=json"], "optimized": ["--frozen", "--release"], "test": ["--frozen", "--all-targets", "--no-fail-fast"]}`

## Pair outcomes and job timings

| Round | Job | Cold | Warm | Included | Queue s | Runner s | Push to result s | Billed s |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| [1](https://github.com/ticoteam/runner-rust/actions/runs/52390653138/job/162054028390) | success | complete | complete | yes | 3.0 | 1441.0 | 1447.0 | unknown |
| [2](https://github.com/ticoteam/runner-rust/actions/runs/52390653138/job/162054028406) | success | complete | complete | yes | 3.0 | 1511.0 | 1517.0 | unknown |
| [3](https://github.com/ticoteam/runner-rust/actions/runs/52390653138/job/162054028450) | failure | complete | failed tests (exit 101) | no | 3.0 | 1184.0 | 1190.0 | unknown |
| [4](https://github.com/ticoteam/runner-rust/actions/runs/52390653138/job/162054028570) | success | complete | complete | yes | 3.0 | 1525.0 | 1531.0 | unknown |
| [5](https://github.com/ticoteam/runner-rust/actions/runs/52390653138/job/162054028010) | success | complete | complete | yes | 3.0 | 1480.0 | 1486.0 | unknown |


| Round | RAM KiB | Free bytes | Cold passed / ignored | Warm passed / ignored |
| --- | --- | --- | --- | --- |
| 1 | 16366488 | 91061248000 | 1499 / 0 | 1499 / 0 |
| 2 | 16367492 | 91061280768 | 1499 / 0 | 1499 / 0 |
| 3 | 16078388 | 94500708352 | 1499 / 0 | unknown / unknown |
| 4 | 16367500 | 91063439360 | 1499 / 0 | 1499 / 0 |
| 5 | 16366488 | 91061096448 | 1499 / 0 | 1499 / 0 |

## Command failures

| Round | Phase | Exit | Elapsed s |
| --- | --- | --- | --- |
| 3 | warm.tests | 101 | 243.281550734 |

## Controls

| Round | Control | Exit | Outcome |
| --- | --- | --- | --- |
| 5 | exit_control | 7 | expected |
| 1 | exit_control | 7 | expected |
| 2 | exit_control | 7 | expected |
| 3 | exit_control | 7 | expected |
| 4 | exit_control | 7 | expected |

Original and edited reply assertions and proof checks are timed below. Individual proof control outcomes are unavailable.

## Complete pair measurements

Each statistic is median [min, max]. Missing observations contribute no samples. Only complete pairs from this attempt contribute. The cold pass starts with empty Cargo directories. The warm pass restores a local compressed snapshot on the same worker.

### Stage timers, sizes and job times

Stage seconds include orchestration. Pass elapsed uses UTC timestamps. Queue, runner, push to pair completion and billing apply once per job. Cost is unknown.

| Metric | n | Median [min, max] |
| --- | --- | --- |
| cold.compiler_init (s) | 4 | 0.713349 [0.167979, 2.239541] |
| cold.fetch (s) | 4 | 2.097891 [1.27321, 2.410956] |
| cold.build_debug (s) | 4 | 68.653913 [65.306807, 70.641705] |
| cold.build_release (s) | 4 | 181.362255 [171.727704, 190.530286] |
| cold.noop_release (s) | 4 | 0.125241 [0.112206, 0.170229] |
| cold.verify_original (s) | 4 | 0.004938 [0.004358, 0.005584] |
| cold.check (s) | 4 | 36.882113 [33.052076, 40.494155] |
| cold.noop_check (s) | 4 | 0.191218 [0.172446, 0.224752] |
| cold.tests (s) | 4 | 463.496702 [447.816881, 488.891902] |
| cold.proof_setup (s) | 4 | 1.223632 [1.143591, 4.820312] |
| cold.proofs (s) | 4 | 0.934718 [0.84361, 0.994891] |
| cold.archive (s) | 4 | 103.232072 [101.374188, 108.370311] |
| cold.behavior_edit (s) | 4 | 0.001989 [0.00116, 0.003767] |
| cold.rebuild_debug (s) | 4 | 30.118044 [27.869636, 31.70931] |
| cold.rebuild_release (s) | 4 | 97.298121 [93.340459, 99.293124] |
| cold.verify_edit (s) | 4 | 0.008984 [0.007991, 0.010729] |
| cold.restore_source (s) | 4 | 0.001456 [0.001401, 0.001518] |
| cold.pass_elapsed (s) | 4 | 991.1875 [948.57, 1026.839] |
| cold.debug artifacts rebuilt | 4 | 200 [200, 200] |
| cold.release artifacts rebuilt | 4 | 200 [200, 200] |
| cold.noop_release artifacts rebuilt | 4 | 0 [0, 0] |
| cold.debug_bytes | 4 | 227325920 [227325920, 227325920] |
| cold.release_bytes | 4 | 28601124 [28595432, 28605200] |
| cold.archive_bytes | 4 | 5682338666.5 [5682300765, 5682371883] |
| warm.discard (s) | 4 | 2.932087 [1.573759, 3.903022] |
| warm.restore (s) | 4 | 84.281631 [78.457995, 122.485522] |
| warm.compiler_init (s) | 4 | 0.031524 [0.023052, 0.049228] |
| warm.fetch (s) | 4 | 0.250215 [0.196291, 2.969995] |
| warm.build_debug (s) | 4 | 0.242528 [0.197838, 2.030341] |
| warm.build_release (s) | 4 | 0.23287 [0.191901, 0.964249] |
| warm.noop_release (s) | 4 | 0.121772 [0.108925, 0.13436] |
| warm.verify_original (s) | 4 | 0.04269 [0.035349, 0.045767] |
| warm.check (s) | 4 | 0.274782 [0.230397, 0.284588] |
| warm.noop_check (s) | 4 | 0.189266 [0.174522, 0.20462] |
| warm.tests (s) | 4 | 267.495024 [251.778213, 271.962201] |
| warm.proof_setup (s) | 4 | 0.878101 [0.774556, 0.958827] |
| warm.proofs (s) | 4 | 0.947112 [0.885395, 1.004942] |
| warm.behavior_edit (s) | 4 | 0.000276 [0.000253, 0.000333] |
| warm.rebuild_debug (s) | 4 | 28.100032 [26.93958, 29.540038] |
| warm.rebuild_release (s) | 4 | 95.053351 [93.527162, 96.69676] |
| warm.verify_edit (s) | 4 | 0.004804 [0.004396, 0.006087] |
| warm.restore_source (s) | 4 | 0.000254 [0.000207, 0.000328] |
| warm.pass_elapsed (s) | 4 | 485.4725 [459.547, 520.032] |
| warm.debug artifacts rebuilt | 4 | 0 [0, 0] |
| warm.release artifacts rebuilt | 4 | 0 [0, 0] |
| warm.noop_release artifacts rebuilt | 4 | 0 [0, 0] |
| warm.debug_bytes | 4 | 227325920 [227325920, 227325920] |
| warm.release_bytes | 4 | 28601124 [28595432, 28605200] |
| worker.free_bytes | 4 | 91061264384 [91061096448, 91063439360] |
| job.queue (s) | 4 | 3 [3, 3] |
| job.runner (s) | 4 | 1495.5 [1441, 1525] |
| job.push_to_result (s) | 4 | 1501.5 [1447, 1531] |
| job.billed (s) | 0 | unknown |

### Command resources

CPU seconds sum user and system time. Average cores equal CPU seconds divided by command elapsed seconds per observation. Peak RSS is the largest individual process reported by Linux wait4.

| Phase | n | Elapsed s | CPU s | Average cores | Peak RSS KiB |
| --- | --- | --- | --- | --- | --- |
| cold.compiler_init.rustc | 4 | 0.198972 [0.117003, 1.740573] | 0.031467 [0.022815, 0.040442] | 0.13821 [0.023235, 0.25919] | 27030 [26796, 27064] |
| cold.compiler_init.cargo | 4 | 0.50153 [0.050375, 0.522859] | 0.016865 [0.012821, 0.019287] | 0.036231 [0.024521, 0.330778] | 14796 [14776, 14900] |
| cold.fetch | 4 | 2.097636 [1.272936, 2.410692] | 1.3422 [1.047208, 1.53652] | 0.651396 [0.552268, 0.907262] | 170924 [169452, 173472] |
| cold.build_debug | 4 | 68.650412 [65.304459, 70.638907] | 180.749659 [157.640547, 188.331986] | 2.576802 [2.413932, 2.786924] | 1981614 [1930004, 1987412] |
| cold.build_release | 4 | 181.359915 [171.72553, 190.527237] | 566.267231 [540.234172, 591.355008] | 3.122228 [3.103782, 3.145916] | 1555956 [1553168, 1557660] |
| cold.noop_release | 4 | 0.123268 [0.110041, 0.168061] | 0.124694 [0.110717, 0.169267] | 1.008005 [1.006146, 1.013815] | 61820 [61688, 62116] |
| cold.verify_original.debug | 4 | 0.002789 [0.002535, 0.003121] | 0.002682 [0.002408, 0.003001] | 0.960206 [0.949819, 0.963599] | 15900 [15836, 16032] |
| cold.verify_original.release | 4 | 0.001679 [0.001398, 0.001925] | 0.001563 [0.001294, 0.001822] | 0.930679 [0.924503, 0.946362] | 15900 [15836, 16032] |
| cold.check | 4 | 36.88191 [33.051862, 40.49391] | 119.953182 [107.406847, 132.464533] | 3.252388 [3.249646, 3.271221] | 1208776 [1197108, 1209980] |
| cold.noop_check | 4 | 0.190975 [0.172198, 0.224501] | 0.192207 [0.173244, 0.220546] | 1.005982 [0.982384, 1.007114] | 65898 [65660, 66036] |
| cold.tests | 4 | 463.444875 [447.815158, 488.844167] | 929.070177 [833.179274, 1005.86657] | 2.006113 [1.856665, 2.057643] | 2098324 [2095052, 2101756] |
| cold.proof_setup | 4 | 1.215467 [1.142734, 4.811932] | 0.957885 [0.818683, 1.096098] | 0.748522 [0.227787, 0.796337] | 124496 [124012, 124804] |
| cold.proofs | 4 | 0.931215 [0.839232, 0.991281] | 0.934131 [0.84164, 0.984053] | 0.99975 [0.992708, 1.010034] | 47254 [47236, 47300] |
| cold.archive | 4 | 103.206342 [101.372084, 108.368837] | 134.631489 [114.870488, 146.597386] | 1.272748 [1.110128, 1.446132] | 52716 [52248, 52784] |
| cold.rebuild_debug | 4 | 30.11782 [27.860397, 31.705917] | 50.905905 [47.607314, 52.879727] | 1.726896 [1.561407, 1.747451] | 1940750 [1884392, 1980328] |
| cold.rebuild_release | 4 | 97.297881 [93.340208, 99.292874] | 295.169216 [285.611934, 298.900713] | 3.035098 [3.001738, 3.066565] | 1546946 [1527356, 1554224] |
| cold.verify_edit.debug | 4 | 0.003563 [0.003171, 0.003924] | 0.002738 [0.002559, 0.003089] | 0.797084 [0.716373, 0.821241] | 15900 [15836, 16032] |
| cold.verify_edit.release | 4 | 0.001625 [0.00135, 0.001878] | 0.001535 [0.001286, 0.001773] | 0.948459 [0.929792, 0.956835] | 15900 [15836, 16032] |
| warm.discard | 4 | 2.931316 [1.57307, 3.902365] | 1.170962 [0.648216, 2.851499] | 0.554655 [0.198653, 0.730711] | 15900 [15836, 16032] |
| warm.restore | 4 | 84.279806 [78.45607, 122.455261] | 79.059222 [68.273576, 88.632837] | 0.96491 [0.557539, 1.059999] | 15900 [15836, 16032] |
| warm.compiler_init.rustc | 4 | 0.018988 [0.013776, 0.023985] | 0.013432 [0.012285, 0.017674] | 0.814516 [0.55528, 0.91946] | 29174 [28868, 29248] |
| warm.compiler_init.cargo | 4 | 0.011181 [0.008699, 0.01961] | 0.009194 [0.00807, 0.010165] | 0.887852 [0.427124, 0.963089] | 15900 [15836, 16032] |
| warm.fetch | 4 | 0.249815 [0.195956, 2.962065] | 0.137235 [0.118105, 0.150108] | 0.595388 [0.042909, 0.60271] | 58726 [58172, 58856] |
| warm.build_debug | 4 | 0.192178 [0.15309, 1.111984] | 0.134605 [0.117884, 0.148686] | 0.762313 [0.112314, 0.77003] | 61256 [61056, 61408] |
| warm.build_release | 4 | 0.230527 [0.188954, 0.961988] | 0.137588 [0.123296, 0.150819] | 0.646255 [0.128168, 0.67566] | 61004 [60804, 61324] |
| warm.noop_release | 4 | 0.119562 [0.107179, 0.131826] | 0.120516 [0.107881, 0.132985] | 1.007945 [1.006548, 1.008791] | 61118 [60796, 61652] |
| warm.verify_original.debug | 4 | 0.030458 [0.025127, 0.032052] | 0.007398 [0.005748, 0.008965] | 0.257978 [0.180106, 0.309129] | 15900 [15836, 16032] |
| warm.verify_original.release | 4 | 0.011433 [0.009718, 0.013184] | 0.003301 [0.002678, 0.004063] | 0.315645 [0.20312, 0.345078] | 15900 [15836, 16032] |
| warm.check | 4 | 0.274568 [0.230209, 0.28433] | 0.20259 [0.178728, 0.224488] | 0.786384 [0.668981, 0.800706] | 65520 [65220, 65628] |
| warm.noop_check | 4 | 0.189026 [0.174315, 0.204363] | 0.189665 [0.175233, 0.205542] | 1.005517 [1.000128, 1.006203] | 65522 [65208, 65780] |
| warm.tests | 4 | 267.492263 [251.775695, 271.960742] | 155.440896 [129.536021, 178.850465] | 0.594504 [0.487967, 0.657633] | 147882 [144284, 151352] |
| warm.proof_setup | 4 | 0.877875 [0.77434, 0.95861] | 0.645349 [0.574594, 0.693001] | 0.729186 [0.684594, 0.796433] | 124264 [124164, 124912] |
| warm.proofs | 4 | 0.946139 [0.884538, 1.00463] | 0.951006 [0.893939, 1.016206] | 1.010769 [0.999321, 1.011523] | 47252 [47164, 47308] |
| warm.rebuild_debug | 4 | 28.099809 [26.939377, 29.539835] | 49.890424 [47.914394, 51.489261] | 1.764262 [1.743045, 1.801099] | 1892372 [1874644, 1984872] |
| warm.rebuild_release | 4 | 95.053102 [93.526935, 96.696554] | 289.492989 [286.323458, 295.991578] | 3.054444 [3.033911, 3.071141] | 1543486 [1541664, 1547700] |
| warm.verify_edit.debug | 4 | 0.002747 [0.002623, 0.003669] | 0.002628 [0.002504, 0.003525] | 0.956817 [0.954666, 0.960749] | 15900 [15836, 16032] |
| warm.verify_edit.release | 4 | 0.001527 [0.001366, 0.001867] | 0.001429 [0.001284, 0.00177] | 0.938549 [0.935203, 0.948234] | 15900 [15836, 16032] |
