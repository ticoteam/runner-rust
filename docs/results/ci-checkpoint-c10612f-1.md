# Rust CI [run 52396172662](https://github.com/ticoteam/runner-rust/actions/runs/52396172662/attempts/1)

**Complete pairs 5/5** · Attempt 1 · Source `c10612f597df11025cf7ea3414bdce96b41347b7` · Instrumentation `c10612f597df11025cf7ea3414bdce96b41347b7`

GitHub-hosted ubuntu-24.04 · x86_64 · 4 logical cores · Image 20261129.29.1

`rustc 1.100.1 (20ddd0171 2026-11-25)` · `cargo 1.100.1 (3acc79c0c 2026-11-05)` · Compiler installation skipped.

Cargo flags `{"build": ["--frozen"], "check": ["--frozen", "--all-targets"], "initial_debug": ["--frozen", "--message-format=json"], "initial_release": ["--frozen", "--release", "--message-format=json"], "noop_release": ["--frozen", "--release", "--message-format=json"], "optimized": ["--frozen", "--release"], "test": ["--frozen", "--all-targets", "--no-fail-fast"]}`

## Pair outcomes and job timings

| Round | Job | Cold | Warm | Included | Queue s | Runner s | Push to result s | Billed s |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| [1](https://github.com/ticoteam/runner-rust/actions/runs/52396172662/job/162072799368) | success | complete | complete | yes | 3.0 | 1241.0 | 1247.0 | unknown |
| [2](https://github.com/ticoteam/runner-rust/actions/runs/52396172662/job/162072799137) | success | complete | complete | yes | 3.0 | 1245.0 | 1251.0 | unknown |
| [3](https://github.com/ticoteam/runner-rust/actions/runs/52396172662/job/162072799254) | success | complete | complete | yes | 3.0 | 1513.0 | 1519.0 | unknown |
| [4](https://github.com/ticoteam/runner-rust/actions/runs/52396172662/job/162072798598) | success | complete | complete | yes | 3.0 | 1440.0 | 1446.0 | unknown |
| [5](https://github.com/ticoteam/runner-rust/actions/runs/52396172662/job/162072799054) | success | complete | complete | yes | 3.0 | 1260.0 | 1266.0 | unknown |


| Round | RAM KiB | Free bytes | Cold passed / ignored | Warm passed / ignored |
| --- | --- | --- | --- | --- |
| 1 | 16078392 | 94501707776 | 1508 / 0 | 1508 / 0 |
| 2 | 16078384 | 94501744640 | 1508 / 0 | 1508 / 0 |
| 3 | 16367500 | 91054829568 | 1508 / 0 | 1508 / 0 |
| 4 | 16366488 | 91054829568 | 1508 / 0 | 1508 / 0 |
| 5 | 16078396 | 94501732352 | 1508 / 0 | 1508 / 0 |

## Command failures

No failed commands recorded.

## Controls

| Round | Control | Exit | Outcome |
| --- | --- | --- | --- |
| 4 | exit_control | 7 | expected |
| 5 | exit_control | 7 | expected |
| 2 | exit_control | 7 | expected |
| 3 | exit_control | 7 | expected |
| 1 | exit_control | 7 | expected |

Original and edited reply assertions and proof checks are timed below. Individual proof control outcomes are unavailable.

## Complete pair measurements

Each statistic is median [min, max]. Missing observations contribute no samples. Only complete pairs from this attempt contribute. The cold pass starts with empty Cargo directories. The warm pass restores a local compressed snapshot on the same worker.

### Stage timers, sizes and job times

Stage seconds include orchestration. Pass elapsed uses UTC timestamps. Queue, runner, push to pair completion and billing apply once per job. Cost is unknown.

| Metric | n | Median [min, max] |
| --- | --- | --- |
| cold.compiler_init (s) | 5 | 2.522672 [0.210292, 4.33046] |
| cold.fetch (s) | 5 | 1.637551 [1.539728, 3.127336] |
| cold.build_debug (s) | 5 | 57.442941 [48.457987, 62.105441] |
| cold.build_release (s) | 5 | 140.508044 [134.807405, 170.793867] |
| cold.noop_release (s) | 5 | 0.097823 [0.090454, 0.114719] |
| cold.verify_original (s) | 5 | 0.004078 [0.003616, 0.00469] |
| cold.check (s) | 5 | 27.505321 [25.931072, 34.257931] |
| cold.noop_check (s) | 5 | 0.148463 [0.142393, 0.181131] |
| cold.tests (s) | 5 | 391.526017 [385.168718, 485.78215] |
| cold.proof_setup (s) | 5 | 3.276286 [1.207718, 4.94288] |
| cold.proofs (s) | 5 | 0.673288 [0.668212, 1.085608] |
| cold.archive (s) | 5 | 75.102674 [70.321701, 104.863371] |
| cold.behavior_edit (s) | 5 | 0.000869 [0.000801, 0.012209] |
| cold.rebuild_debug (s) | 5 | 22.582731 [22.157539, 27.659759] |
| cold.rebuild_release (s) | 5 | 76.229332 [73.223356, 91.281127] |
| cold.verify_edit (s) | 5 | 0.004197 [0.004062, 0.006893] |
| cold.restore_source (s) | 5 | 0.001737 [0.00106, 0.002048] |
| cold.pass_elapsed (s) | 5 | 790.719 [776.982, 945.954] |
| cold.debug artifacts rebuilt | 5 | 200 [200, 200] |
| cold.release artifacts rebuilt | 5 | 200 [200, 200] |
| cold.noop_release artifacts rebuilt | 5 | 0 [0, 0] |
| cold.debug_bytes | 5 | 227214000 [227214000, 227214000] |
| cold.release_bytes | 5 | 28608232 [28605048, 28612256] |
| cold.archive_bytes | 5 | 5685485133 [5683268008, 5685548986] |
| warm.discard (s) | 5 | 1.116161 [0.637997, 5.691688] |
| warm.restore (s) | 5 | 106.402411 [105.081431, 140.424224] |
| warm.compiler_init (s) | 5 | 0.020844 [0.018431, 0.212288] |
| warm.fetch (s) | 5 | 0.472023 [0.281169, 0.770378] |
| warm.build_debug (s) | 5 | 0.216166 [0.135586, 0.466422] |
| warm.build_release (s) | 5 | 0.098549 [0.093401, 0.273299] |
| warm.noop_release (s) | 5 | 0.098229 [0.093741, 0.114504] |
| warm.verify_original (s) | 5 | 0.038231 [0.003873, 0.050971] |
| warm.check (s) | 5 | 0.204522 [0.189935, 0.27969] |
| warm.noop_check (s) | 5 | 0.146536 [0.139721, 0.170945] |
| warm.tests (s) | 5 | 243.79162 [241.211389, 292.998226] |
| warm.proof_setup (s) | 5 | 0.832411 [0.725904, 1.098289] |
| warm.proofs (s) | 5 | 0.748996 [0.650651, 0.970522] |
| warm.behavior_edit (s) | 5 | 0.000168 [0.000149, 0.000354] |
| warm.rebuild_debug (s) | 5 | 23.612855 [21.142609, 28.768784] |
| warm.rebuild_release (s) | 5 | 79.119676 [73.865057, 90.560647] |
| warm.verify_edit (s) | 5 | 0.004179 [0.003891, 0.004757] |
| warm.restore_source (s) | 5 | 0.000298 [0.000129, 0.000316] |
| warm.pass_elapsed (s) | 5 | 455.276 [444.956, 554.829] |
| warm.debug artifacts rebuilt | 5 | 0 [0, 0] |
| warm.release artifacts rebuilt | 5 | 0 [0, 0] |
| warm.noop_release artifacts rebuilt | 5 | 0 [0, 0] |
| warm.debug_bytes | 5 | 227214000 [227214000, 227214000] |
| warm.release_bytes | 5 | 28608232 [28605048, 28612256] |
| worker.free_bytes | 5 | 94501707776 [91054829568, 94501744640] |
| job.queue (s) | 5 | 3 [3, 3] |
| job.runner (s) | 5 | 1260 [1241, 1513] |
| job.push_to_result (s) | 5 | 1266 [1247, 1519] |
| job.billed (s) | 0 | unknown |

### Command resources

CPU seconds sum user and system time. Average cores equal CPU seconds divided by command elapsed seconds per observation. Peak RSS is the largest individual process reported by Linux wait4.

| Phase | n | Elapsed s | CPU s | Average cores | Peak RSS KiB |
| --- | --- | --- | --- | --- | --- |
| cold.compiler_init.rustc | 5 | 1.66395 [0.129494, 3.890039] | 0.027987 [0.021124, 0.031582] | 0.01682 [0.008119, 0.163127] | 27028 [26992, 27184] |
| cold.compiler_init.cargo | 5 | 0.455326 [0.08041, 0.857875] | 0.012827 [0.011447, 0.014396] | 0.026051 [0.014952, 0.160453] | 14920 [14900, 15044] |
| cold.fetch | 5 | 1.637288 [1.539483, 3.127088] | 0.856965 [0.831558, 1.290655] | 0.523405 [0.412734, 0.685486] | 172144 [169348, 180744] |
| cold.build_debug | 5 | 57.441199 [48.45621, 62.103053] | 127.260138 [123.213715, 153.574002] | 2.342943 [2.144756, 2.796551] | 1904000 [1873548, 1917472] |
| cold.build_release | 5 | 140.506384 [134.805771, 170.791629] | 437.944523 [422.782343, 538.94566] | 3.125489 [3.066569, 3.155574] | 1557640 [1552868, 1561972] |
| cold.noop_release | 5 | 0.096236 [0.089059, 0.112777] | 0.097693 [0.090445, 0.114014] | 1.015138 [1.008789, 1.019773] | 61840 [61496, 62092] |
| cold.verify_original.debug | 5 | 0.002427 [0.002097, 0.002762] | 0.002318 [0.002002, 0.002655] | 0.95493 [0.954046, 0.9613] | 16032 [15940, 16140] |
| cold.verify_original.release | 5 | 0.001317 [0.001184, 0.001542] | 0.001227 [0.001121, 0.001463] | 0.94197 [0.929939, 0.948751] | 16032 [15940, 16140] |
| cold.check | 5 | 27.505107 [25.930901, 34.257739] | 88.30896 [84.012969, 110.952649] | 3.216217 [3.201391, 3.239879] | 1211232 [1192228, 1216560] |
| cold.noop_check | 5 | 0.148189 [0.142219, 0.180887] | 0.149439 [0.143402, 0.18183] | 1.008319 [1.005215, 1.010675] | 65912 [65672, 66136] |
| cold.tests | 5 | 391.522612 [385.165314, 485.721316] | 680.823107 [661.559459, 826.736471] | 1.734082 [1.67037, 1.873595] | 2102876 [2098976, 2102956] |
| cold.proof_setup | 5 | 3.275715 [1.199338, 4.942299] | 0.688743 [0.678594, 0.813443] | 0.215833 [0.139357, 0.675088] | 124816 [124128, 125576] |
| cold.proofs | 5 | 0.672697 [0.667769, 0.817601] | 0.67791 [0.65868, 0.816615] | 0.998859 [0.986389, 1.00775] | 47276 [47256, 47308] |
| cold.archive | 5 | 75.102313 [70.321378, 104.861929] | 100.154948 [93.092768, 111.451101] | 1.323819 [0.97066, 1.347376] | 52592 [44732, 52728] |
| cold.rebuild_debug | 5 | 22.582494 [22.157296, 27.659526] | 39.68403 [38.802664, 47.114161] | 1.751236 [1.658108, 1.757292] | 1917760 [1895204, 1961848] |
| cold.rebuild_release | 5 | 76.229113 [73.223121, 91.280876] | 225.454531 [224.359115, 281.327543] | 3.043892 [2.957591, 3.081999] | 1557744 [1553224, 1570060] |
| cold.verify_edit.debug | 5 | 0.002378 [0.002253, 0.003374] | 0.002252 [0.002111, 0.002535] | 0.936869 [0.731252, 0.947048] | 16032 [15940, 16140] |
| cold.verify_edit.release | 5 | 0.00128 [0.001148, 0.00146] | 0.001183 [0.001077, 0.00133] | 0.92425 [0.84069, 0.938309] | 16032 [15940, 16140] |
| warm.discard | 5 | 1.115965 [0.637809, 5.691413] | 1.031594 [0.500163, 2.022981] | 0.778816 [0.355444, 0.924397] | 16032 [15940, 16140] |
| warm.restore | 5 | 106.401999 [105.080985, 140.420116] | 50.219292 [48.213133, 71.64324] | 0.47791 [0.457235, 0.56791] | 16032 [15940, 16140] |
| warm.compiler_init.rustc | 5 | 0.013171 [0.010639, 0.161334] | 0.01024 [0.0101, 0.015001] | 0.792113 [0.092981, 0.956017] | 29292 [29176, 29376] |
| warm.compiler_init.cargo | 5 | 0.007543 [0.007375, 0.050492] | 0.006969 [0.006709, 0.010472] | 0.896737 [0.207399, 0.931916] | 16032 [15940, 16140] |
| warm.fetch | 5 | 0.471805 [0.265424, 0.769994] | 0.086899 [0.083551, 0.121233] | 0.182293 [0.157447, 0.416567] | 58668 [58280, 58824] |
| warm.build_debug | 5 | 0.174091 [0.130097, 0.460272] | 0.10508 [0.092378, 0.119846] | 0.646313 [0.2283, 0.733719] | 61144 [61060, 61612] |
| warm.build_release | 5 | 0.096935 [0.091822, 0.271292] | 0.095002 [0.085841, 0.125429] | 0.933173 [0.462339, 0.992266] | 61460 [60728, 61616] |
| warm.noop_release | 5 | 0.096753 [0.092225, 0.112645] | 0.092652 [0.088814, 0.113332] | 0.997293 [0.95001, 1.006102] | 61372 [61244, 61656] |
| warm.verify_original.debug | 5 | 0.0297 [0.00216, 0.036492] | 0.005408 [0.00195, 0.00745] | 0.186967 [0.148197, 0.902942] | 16032 [15940, 16140] |
| warm.verify_original.release | 5 | 0.001393 [0.001289, 0.01401] | 0.001282 [0.001199, 0.003416] | 0.909434 [0.174589, 0.930038] | 16032 [15940, 16140] |
| warm.check | 5 | 0.204329 [0.189817, 0.279446] | 0.154233 [0.143654, 0.187231] | 0.754827 [0.670007, 0.756803] | 65604 [65368, 65888] |
| warm.noop_check | 5 | 0.146306 [0.139585, 0.170721] | 0.147419 [0.14066, 0.171657] | 1.006398 [1.005248, 1.007701] | 65608 [65068, 65716] |
| warm.tests | 5 | 243.790575 [241.210437, 292.996648] | 100.986862 [96.498536, 147.849345] | 0.414236 [0.398742, 0.506695] | 151452 [144040, 151564] |
| warm.proof_setup | 5 | 0.832191 [0.725689, 1.098041] | 0.465028 [0.439153, 0.562978] | 0.566422 [0.495151, 0.676501] | 124520 [124272, 124680] |
| warm.proofs | 5 | 0.748701 [0.650309, 0.970186] | 0.756167 [0.656392, 0.878271] | 1.009354 [0.90526, 1.010752] | 47348 [47192, 47380] |
| warm.rebuild_debug | 5 | 23.612612 [21.142396, 28.768554] | 41.435581 [38.201032, 46.751581] | 1.773542 [1.611551, 1.806845] | 1917572 [1876528, 1964680] |
| warm.rebuild_release | 5 | 79.119435 [73.864831, 90.560413] | 234.010338 [226.737734, 279.756536] | 3.053044 [2.820357, 3.08917] | 1552536 [1548436, 1554564] |
| warm.verify_edit.debug | 5 | 0.002439 [0.00224, 0.002788] | 0.002311 [0.002118, 0.002662] | 0.947483 [0.945569, 0.954836] | 16032 [15940, 16140] |
| warm.verify_edit.release | 5 | 0.001329 [0.001203, 0.001529] | 0.001255 [0.00112, 0.001454] | 0.930976 [0.927048, 0.950831] | 16032 [15940, 16140] |
