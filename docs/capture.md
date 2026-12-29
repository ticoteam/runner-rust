# Opt-in fixture capture

On 2026-12-28 UTC, one delegated contributor inspected the pinned behavior by 14:23:34, chose an in-memory recorder by 14:24:37 and added the unit and loopback tests by 14:26:23. The coordinator integrated the worker and settlement calls in [turn.rs](../src/turn.rs). Exact start, usage, cache split, cost, first compile and first hosted result are unknown. No local build, formatting, lint or test ran for this work.

## Contract

The [pinned host switch](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/mod.rs#L1381-L1389) enables Codex and Claude. The [recorder](../src/turn/capture.rs) requires the exact string `"on"` in `config.capture_stream`. It labels Claude Code as `claude`. An unsupported host suspends recording, including when reached after a supported host. A fallback adds a start row to the same timeline. The first supported provider names the upload.

Each NDJSON row contains elapsed milliseconds and a direction. Start rows give the provider. Input and output rows use `in` and `out` relative to the runner. Blank input disappears. As in the [reference recorder](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/capture.rs), each serialized row including its newline counts toward 5,000,000 bytes. A row that will not fit contributes to `dropped_bytes`, sets `truncated` and may leave a `skipped` marker. Markers can extend the stream by 100,000 bytes. Smaller subsequent rows can still fit within the ordinary budget.

The [settlement sequence](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L2304-L2313) places the upload after successful event flush and before completion. The worker posts once to the loopback hub at `attempts/{id}/capture` with key `capture:{id}`. The body contains `provider`, `frames`, `truncated` and `dropped_bytes`. Upload failure leaves the saved result untouched. A replay of the saved result carries no capture.

## Evidence

All four passed in [hosted x64 verification at 7d84b67](https://github.com/ticoteam/runner-rust/actions/runs/52315989421).

| Test | Observation to check |
| --- | --- |
| `exact_opt_in_and_supported_hosts_only` | Missing, boolean, null and incorrectly spelled flags stay disabled. Pi and Antigravity alone yield no upload. |
| `fallback_shares_one_sanitized_timeline` | Both directions, escaped and nested values, unknown keys, malformed text, blank lines, unsupported hop, provider alias, simulated elapsed time and single consumption. Covers part of the pinned masking test. |
| `oversized_row_allows_the_ending_and_marker_reserve_is_bounded` | A synthetic oversized row is counted, the terminal event survives, and exhausted marker space cannot lose the omission count. Covers the pinned limit test at the serialization boundary. |
| [`capture_is_optional_ordered_and_best_effort_across_fallback`](../tests/capture.rs) | Real fixture pipes and loopback HTTP. A Codex quota failure continues on Claude, a separate Claude upload gets HTTP 503, and disabled Codex and unsupported Pi skip upload. Check event order, key, final result and absence of prompt and temporary directory in the capture. |

## Gaps

The study accepts only built-in synthetic fixtures. Protocol fields and fixed labels pass a small allowlist. Identifiers, free text and malformed lines are masked. Unknown keys are discarded. These reduced frames cannot reproduce arbitrary sessions. Byte counts apply to the reduced representation. Selective masking across concurrent secret grants and credential refreshes is outside this experiment.

There are no capture files. File permissions, removal, recovery of abandoned files and the reference seven-day cleanup remain untested and unimplemented. A crash loses the recording. The byte limit covers retained rows only. Peak memory while parsing, serializing and posting, exact timing, interrupted settlement, lease loss during upload, reuse and server export remain unproved. The optional upload uses the normal hub timeout and can delay completion. No response body or rejection detail is logged.
