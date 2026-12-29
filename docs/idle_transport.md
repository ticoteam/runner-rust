# Idle health and event transport

On 2026-12-28 at 13:54 UTC the source comparison against
[Tico c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src)
identified two missing behaviors. The reference starts an independent health
timer beside the event stream in `runner.rs`. A confirmed live stream also
changes the deadlines for empty claims, assignment syncs and heartbeats.
The existing [idle resource check](idle.md) uses keepalive comments only.
Its ten seconds cover fallback polling and end before the first health sample.

## Synthetic inputs

[The sampler](../src/supervisor/idle.rs) reads `integrations.idle_load` from
the temporary runner config each time. `ps` holds fixture lines with CPU
percent, RSS in KiB, elapsed time and executable name. `docker` holds
tab-separated name, CPU percent and used memory with an optional limit.
`HEALTH_BUSY_CPU` and `HEALTH_BUSY_MB` accept finite numbers or numeric
strings, defaulting to 50 and 2048. No live process or container inventory,
ambient settings, credentials or external helpers are read. This omits the
reference's command discovery, 20/40-second process timeouts, pipe draining
and real platform output validation. Supply executable names only. Inputs
are synthetic and the name filter does not parse command lines.

The first report after 60 seconds has an empty `busy` list. The one-hour
timer continues on its own, including after a 404. Names must reach either
threshold twice consecutively. Both process peaks are independent. The
current numbers go to the loopback hub, rounded to tenths. Only the first
50 findings by descending CPU, descending memory and ascending name are
sent. All busy names survive until the next sample in memory. A missing
fixture yields an empty sample. An unreadable config skips a tick.

## Evidence as of 2026-12-28 14:00 UTC

These are authored checks pending hosted execution. The timer checks use
synthetic elapsed time. They yield no wall-time, throughput or cost result.

| Pinned behavior | Rewrite checks |
| --- | --- |
| `idle_load.rs` base names, elapsed time and container units | `bounded_names_and_mixed_units` |
| CPU and memory thresholds, harness exclusions, process maxima, UTC payload, refusal, clearing | `hourly_even_when_empty_or_refused` in [loopback fixtures](../tests/idle_transport.rs) |
| Consecutive samples, restart, sort order, report cap | `tracks_all_busy_names_before_limiting_the_report` |
| `runner.rs` empty claim waits of 0.5, 1 and 2 seconds, live hint window of 150 seconds, five-minute backstop, post-drop grace and lease replay | `grace_ends_at_the_fallback_deadline_and_replay_is_independent` in [polling](../src/supervisor/polling.rs) |
| Fifteen-second maintenance, changed or forced heartbeat, 60-second quiet deadline and 300-second live sync | `quiet_live_checks_still_send_changes_forced_and_periodic_beats` |
| `events.rs` first ready, empty claims after 2, 4 and 8 seconds, immediate work, capacity and assignment hints | `ready_slows_empty_claims_and_hints_wake_only_the_requested_reads` |
| Cursor, malformed input, reset and jitter bounds | [Decoder checks](../tests/delivery_notices.rs) |

[The supervisor](../src/supervisor.rs) preserves a short retry for unanswered
claims. A missed answer may already hold a lease. A clean rollover after
240 seconds reconnects immediately. Unreachable reconnect attempts shortly
after a live drop use the existing two-second cap. Forced check-ins and
instruction retries bypass quiet suppression. The supervisor advertises
`push_hints_v1` and passes pushed bot names to the turn engine.

Remaining gaps include staggered catch-up after a release or cursor gap,
re-asking recently consumed channels on resume, shared outage backoff
across services, concurrent maintenance during long claims, and per-turn
input, relay and voice timing under interrupted streams. The decoder
rejects malformed frames as a chunk. The reference can instead interpret
a malformed runner event as a request for a full refresh. Actual network
rollovers, prolonged outages, repeated log suppression, multi-hour resource
growth and platform parity remain unverified.
