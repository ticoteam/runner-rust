# Offline CI report

Use [ci_report.py](../scripts/ci_report.py) with one sanitized [measurement](measurement.md) attempt. Python 3.11 or newer needs only the standard library. The script reads JSON from a file or `-` for standard input and writes Markdown to standard output. It makes no network requests and requires no CI environment variables.

```sh
python3 scripts/ci_report.py docs/results/ci-trial-2.json > trial-2.md
python3 scripts/ci_report.py docs/results/ci-trial-1.json > trial-1.md
```

## Input and scope

Use the shape of [trial 2](results/ci-trial-2.json). Supply the numeric GitHub `run`, a `MEASURE` array of pair records, a `RESOURCE` array of command records, and a `TIMING` array containing the job timing map keyed by round. Include `CONTROL` records separately if collected. Use only the approved public fields from the matching hosted attempt. Never supply raw logs or private data. The renderer assumes sanitized input.

The renderer recomputes statistics from observations and ignores `SUMMARY`. A pair may include `free_bytes` at worker start and each pass may include `debug_bytes` alongside `release_bytes`. Older captures omit these fields. Missing resources, sizes and job metadata remain unknown. The run link leads to the specific attempt when recorded.

Keep each attempt in its own file, including retries of the same source. Duplicate round, cache or command observations, conflicting run or revision identifiers, multiple timing maps and conflicting worker classes, toolchains or flags cause an error. Resource records omit the attempt number, so the collector must keep attempts separate even when different rounds have no overlapping identifiers.

## Reading partial results

A report can succeed with fewer than five complete pairs. Check the complete count and the sample size in each row before comparing results. A missing pass, failed stage, missing required stage time, absent positive test count, unsuccessful job conclusion or recorded failed command removes the entire pair from the aggregate tables. An unknown job conclusion leaves eligibility to the pass and command records. The outcome table still shows all five slots, including skipped work and any available job times. A failed command retains its own exit and elapsed time. The intentional exit 7 belongs in the separate control table. No control observation counts as a successful command.

The cold and restored tables use separate phases. Each command statistic uses only observations with elapsed time, user and system times and peak RSS. The script adds user and system time, then divides that sum by wall time for each observation before computing medians. Linux peak RSS covers the largest process in the wait accounting. Total concurrent memory is unknown. Command measurements exclude some stage overhead. In-process edits and source restoration have stage timers only. Job timings apply once per pair. Billed time requires its own measurement.

## Validation plan and gaps

| Hosted check | Expected evidence |
| --- | --- |
| [Trial 2](ci.md) | Five complete pairs, 35 command phases with five samples each, cold debug stage median 44.374 s to three decimal places and median queue 3 s. Both optional byte counts are unknown. |
| [Trial 1](results/ci-trial-1.json) | Only round 5 contributes. Cold tests in round 3 and warm tests in rounds 1, 2 and 4 fail with exit 101. Round 3 has no warm pass. |
| Synthetic variations | Add optional sizes, remove a command sample, and check that only the affected metrics change. Duplicate a round or vary its attempt to check rejection. |

One reporting agent prepared the script and these instructions on 2026-12-28, with work observed at 15:29 UTC. Hosted validation is pending at handoff. No local execution, build or benchmark was performed. This reporting task adds no new runner behavior or parity evidence. Exact start, model time, token totals, cache reads and writes, cumulative hours and cost are unknown.

The iteration passed [x64 verification at c1fbcea](https://github.com/ticoteam/runner-rust/actions/runs/52327517825). The Rust cases also passed the [ARM suites](https://github.com/ticoteam/runner-rust/actions/runs/52327517747). Offline report controls run only in x64 verification.
