# Event upload retries

Set `upload_retry_ms` in the synthetic JSON file passed to `tico-runner --config`. The setting takes effect at startup. For example, this configuration waits 250 ms after each retryable failure.

```json
{"synthetic":true,"url":"http://127.0.0.1:4000","upload_retry_ms":250}
```

Omitting the field preserves the one-second delay. The accepted range is 1 through 4,294,967,295 whole milliseconds. Serde decodes the field as a nonzero unsigned 32-bit integer to prevent a busy retry loop and reject overflow. Saving a configuration writes the effective value. Long delays can hold up sequential startup recovery.

`Engine::new` configures one `Delivery` for new attempts and recovered journals. Each upload worker uses the same fixed delay after transport errors and retryable hub responses such as HTTP 429 and 502. The first attempt is immediate when recovery finds pending rows. The retry wait remains interruptible by the stream owner. Batch pacing, size reduction, compatibility responses, lease loss, completion handling and unrelated retries are unchanged.

## Verification

On a trusted revision in the standard GitHub-hosted Ubuntu 24.04 x64 workflow, run `cargo test --locked --test delivery --test runner retry` for the focused checks.

| Check | Evidence |
| --- | --- |
| Parsing | `upload_retry_config_defaults_and_rejects_invalid_values` checks omission, both bounds, zero, negatives, fractions, strings, null and overflow. |
| Timing and identity | The two paused-clock retry tests in `tests/delivery.rs` simulate an unavailable hub and a lost reply. They check repeated 1,000 ms and 37 ms delays within 2 ms, identical range keys and deduplicated content. |
| Executable | `four_concurrent_provider_processes_and_upload_retry` checks the default delay on a live synthetic turn. `configured_upload_retry_reaches_startup_recovery` saves 1,600 ms, leaves an unacknowledged journal row, starts the executable and checks the interval between two loopback requests and one stored event. These real-clock checks assert a lower bound because scheduling can add delay. |

## Post-freeze record

The fresh agent began on 2026-12-28 at 12:01:51 UTC after freeze `d594fd8` and instrumentation `cbfee5d`. Handoff was 2026-12-28 12:03:39 UTC. The agent performed source inspection and edits only, with no nested agents. No blockers were encountered. Compile, formatting, test outcomes, regressions and usage were pending central measurement at handoff.

The isolated change is [7334098](https://github.com/ticoteam/runner-rust/commit/7334098). The lead's aggregate goal counter went from 2,014,629 at 12:01:39 UTC to 2,051,372 at 12:03:45 UTC, a delta of 36,743 tokens over 126 seconds. That interval includes lead monitoring of an unrelated platform failure. The agent reported 108 seconds from inspection to source handoff. The comparison coordinator subsequently reconstructed the individual worker totals below. The goal interval includes concurrent lead work and uses a different accounting boundary. Do not add it to the worker total.

| Dedicated worker interval, UTC on 2026-12-28 | Other input | Cache writes | Output | Excluding cache reads | Cached input | Including reads |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Through the handoff second 12:03:39 | 29,537 | 0 | 3,875 | 33,412 | 441,356 | 474,768 |
| Through worker end 12:03:48.558 | 30,427 | 0 | 4,141 | 34,568 | 526,880 | 561,448 |

The intervals overlap. The full interval includes the handoff. Cache writes were reported as zero. Other input excludes cached reads. No currency charge or billable duration was supplied.

[First verification](https://github.com/ticoteam/runner-rust/actions/runs/52291027445) failed in a concurrent Codex test with a file-link diagnostic. The [ARM run](https://github.com/ticoteam/runner-rust/actions/runs/52291196476) saw that diagnostic in a different concurrency test. [Verification after keeping the supervisor database open](https://github.com/ticoteam/runner-rust/actions/runs/52291457600) passed the suite, including all new tests, followed by [both ARM platforms](https://github.com/ticoteam/runner-rust/actions/runs/52291703241). The one-second default, configured 37 ms delay and 1,600 ms recovery delay passed the checks above. The concurrency failure prevents claiming an entirely clean change-only run. No separate throughput benchmark of the retry option was performed.
