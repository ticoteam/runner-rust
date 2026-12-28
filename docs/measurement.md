# Measuring development CI

## Reproduction

1. Freeze the reviewed runner and lockfile. Check local hooks before pushing. On the assigned branch, change only `.github/measure-revision` to identify the frozen revision and trial. Keep that file free of private details.
2. Have the maintainer `mchusma` push the trusted commit to `mchusma/runner-rust` in `ticoteam/runner-rust`. The [measurement workflow](../.github/workflows/measure.yml) uses scripts at the push SHA and checks out the Rust project under `frozen` at the workflow’s `SOURCE_SHA`. Set this to `cbfee5d26cc622673965fdf6bc2a0630da5363e6` to reproduce the [second trial](ci.md). To measure another source revision, review and pin its full hash in the workflow before changing the marker. The first trial used the push SHA for both scripts and source. It has no pull request or manual dispatch trigger. Both the original and triggering actor must match. Use a fresh push for another complete trial.
3. Open [Measure development runner](https://github.com/ticoteam/runner-rust/actions/workflows/measure.yml) and select that SHA. Record the attempt link, job links, worker and compiler versions, failures, retries and the summary table. Check these against the other implementations before comparing results. Do not combine partial reruns with a different attempt.
4. For machine-readable results, read the JSON after the literal `MEASURE_JSON ` prefix in each pair's log and `TIMING_JSON ` and `SUMMARY_JSON ` in the report log. Keep those records and the individual `RESOURCE_JSON` lines from the five measurement jobs. The [offline report](ci_report.md) consumes a single run and attempt. The summary uses workflow outputs directly and needs no downloaded build artifacts. Full CI logs, test transcripts, identifiers from sessions, private usage data and local paths do not belong in the results.

The experiment runs entirely on five standard GitHub-hosted `ubuntu-24.04` x64 workers and a separate report worker. Each pair checks out the same pinned public Tico fixture, harness and model directories as [verification](../.github/workflows/verify.yml). The reference revision is `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`. The original runner, runtime throughput, platform checks, lint and the later retry change are separate experiments.

## What a pair measures

[The harness](../scripts/measure.py) runs cold first, then warm on the same worker. Only synthetic processes, loopback fixtures and test data participate. The compiler and system utilities come from the worker image. Compiler installation is skipped. Each `compiler_init` measures invoking rustc and Cargo for their versions. The report records the image version, logical CPUs available to the process and total memory in KiB. No CPU or filesystem cache flush is attempted.

| Stage | Operation |
| --- | --- |
| `fetch` | Use a new private Cargo home and target for the cold pass. Fetch the locked x86_64 Linux dependency graph. Use offline mode on the warm pass. |
| `build_debug`, `build_release` | Build the default binary with Cargo's dev profile and then its release profile. Both use `--frozen`. The latter adds `--release` and strips debuginfo per the manifest. Both profile directories start empty on the cold pass. Report optimized bytes separately. The four-hour checkpoint also records debug bytes and the initial available disk space. |
| `verify_original` | Send a synthetic user frame through both executables and assert the original final result. |
| `check`, `noop_check` | Run `cargo check --frozen --all-targets` twice without changes. Use the second invocation for the no-op measurement. |
| `tests` | Run `cargo test --frozen --all-targets --no-fail-fast`, including any test compilation. Report passed and ignored counts separately. Generate new schedule traces for each pass. |
| `proof_setup`, `proofs` | Install EveryState 0.4.14 in a temporary prefix with npm scripts disabled, offline on the warm pass. Run [the proof harness](../scripts/proof.py) against the pinned models, including negative controls. |
| `archive` | After the cold proofs, before editing, time POSIX tar and zstd compression of the isolated Cargo home, target and npm cache. Record compressed bytes. |
| `discard`, `restore` | At warm start, remove the working cache, then time decompression and extraction. Require the registry and both binaries. The snapshot stays on this disposable worker. There is no shared cache, network transfer or cross-run reuse. |
| `behavior_edit`, `rebuild_debug`, `rebuild_release` | In each pass, change the synthetic final reply from “Synthetic reply” to “Measured reply”. Repeat both builds. These times measure an edit with existing artifacts. Cargo's release profile uses its default recompilation policy. |
| `verify_edit`, `restore_source` | Assert the modified reply from both binaries. Restore source bytes and timestamps even if the rebuild fails. No changed binary is reused for the next pass. |

The warm measurements include residual OS caching and a restored target tree. A warm build may reuse all artifacts. The archive cost belongs to cold and discard plus restore belong to warm. A clean compile is measured only for the cold profiles. Clocks for individual stages use monotonic elapsed time. The UTC timestamps bracket each pass including setup and cache operations. Temporary-directory cleanup and checkout are outside both pass timings.

## Reading the result

[The report](../scripts/summarize.py) shows median, minimum, maximum and sample count for complete pairs from one revision and one attempt. A failed or missing pair makes the report fail. Failed-stage times remain in the raw measurement record only. A dash means no sample. Missing service metadata stays unknown. The attempt's jobs API supplies these whole-job timings in seconds at service timestamp precision.

- Queue runs from job creation to job start.
- Runner elapsed runs from job start to completion, including checkout, both passes and cleanup.
- Push-to-result uses the push payload's repository push timestamp and ends when each pair completes. Its maximum gives the last measured job result. The report job is excluded. Reruns lack a fresh push.

Each pair has a single queue and one completion. These are five observations per job metric, shared across cold and warm. The measured job duration cannot establish billed time or actual cost. Both remain unknown without billing records.

## Evidence status and development notes

This protocol alone establishes no successful run or parity. Cite the actual hosted run and summary in the comparison results. One measurement agent prepared the workflow, scripts and instructions. No build, suite or benchmark ran locally during preparation. The agent chose to snapshot before editing because caching the changed binary could invalidate a warm baseline even after restoring the source. Suppressing subprocess output protects private paths and fixture contents at the cost of less detail on failure. The measurement log gives the stage, error type and subprocess exit code when available. Use the separate verification run for further diagnostics.

Exact agent start, model time, cumulative hours, cache reads and writes, uncached input, output tokens and actual cost for this contribution are unknown. No raw usage or session records are collected by the workflow.

## Per-command resource accounting

On Linux x64, [sample.py](../scripts/sample.py) waits for each command with `wait4`. `RESOURCE_JSON` lines hold the public revision, workflow run, job, round, phase, elapsed seconds from process creation through exit, user and system CPU seconds, average busy cores, peak RSS KiB, block input and output operations, voluntary and involuntary context switches and the exit code. A signal gives a negative code. A failed launch leaves code 127 with unavailable measurements omitted. An intentional child exit 7 checks the failure path and is labeled `CONTROL_JSON`. It is excluded from successful command totals.

CPU time and context switches include children that the command waits for. Average busy cores equal user plus system CPU seconds divided by wall seconds. Peak RSS on Linux is the largest individual process high-water mark in that wait accounting. Concurrent processes may use more memory in total. Block counts are kernel counters, not bytes or logical file sizes. The capture files used for private command output may contribute to I/O. Compiler and command phases have separate resource records. In-process Python edits and timestamp restoration have elapsed timing only. Administrative checkout, scheduling, artifact service and billing are outside process accounting.

For the runtime study, each size, pacing policy and clock mode gets a fresh process. It includes the producer, journal, upload loop and test hub. The resource record includes fixture construction and teardown. The application records a narrower stream interval and separate main-to-ready timing. The external runner's version timing includes process launch and exit. Five repetitions alternate the first pacing policy by round and load. Accelerated and simulated modes each run once. The fixed control and real-time modes emit identical rows and check every received payload. Elapsed comparisons use the median of five within-round statistics. No interpolation is used for each round's p95.

The SQLite compatibility adapter and active index are outside the streaming hot path. Each worker emits `IMPORT_JSON` for new and repeated snapshots. `PROJECTION_JSON` records sequential batches of 1, 10 and 30 synthetic claims, starts and terminal writes, including state-file synchronization. The `projection` command resource row also includes compilation of its optimized test target and the test harness. Its wall time must not be interpreted as adapter latency. Separate commands measure idle and the release build. A failed process retains its resource record but supplies no validated throughput value.

## Candidate protocol

The [candidate workflow](../.github/workflows/candidate.yml) uses the push SHA for both the harness and a separate checkout of the candidate. The job checks that checkout's HEAD before measuring. Change `.github/candidate-revision` on the same trusted push as the platform, optimized and workload markers. Preserve both verification attempts at that SHA, including failures. The original and four-hour series use a separate workflow with an independent source pin.

Each of the five candidate workers also runs the accounting exit control. On the first debug and optimized build of each pass, the harness uses Cargo JSON output to count all compiler artifacts and the ones rebuilt. In particular a restored pass can include recompilation. Immediately after the optimized build a further `cargo build --frozen --release --message-format=json` must identify the exact executable and report every artifact fresh. This is the `noop_release` sample. The later edit and both rebuilds keep their ordinary flags. The old studies lack the additional no-op and JSON output, so compare phases separately.

Candidate pairs must have matching nonzero passing counts and no ignored tests. The offline report also requires successful job metadata and resource observations for every command in a complete pair. For five complete candidate pairs expect 185 command records, ten full test passes, ten proof passes and five separate accounting controls. The report counts user and system CPU together and uses the peak RSS of the largest individual process reported by wait4. It cannot measure the concurrent peak of a process tree or recover missing billing data.
