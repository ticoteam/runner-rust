# Claims, task lanes and start admission

The reference is [Tico at c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src). This slice covers execution placement. Git checkout synchronization in the reference's `placement.rs` is a separate concern.

## Ownership and protocol

The supervisor owns the set of live lanes until workers exit. Each lane identifies the bot, the execution lane, and any child task on that lane. The hub's explicit lane wins. Without one, the task session root determines the lane unless the shared bot session or page request applies. Private tasks and private native threads keep their own task session. Maintenance can check both the parent and child.

Each supervisor owns its claim negotiation state. This avoids sharing a refusal across independent test hubs. The first request reports sorted busy lanes and any bots undergoing maintenance. A rejected lane field triggers a bot-only retry and a ten-minute hold. A rejected start-place opt-in triggers one bot-only retry and clears the opt-in until another heartbeat advertises it. The supervisor can recover the same key and body for a minute after an uncertain response, including during drain. A recovered attempt must obtain a fresh start grant.

The worker owns the local permit. A denied start returns the slot while the worker keeps renewing its lease. The presence of `start_reservation_seconds` selects the hub handshake for each attempt. Cached grants are limited to 30 seconds or the shorter advertised lifetime. A worker checks admission again before spawning its fake provider. The synthetic Linux pressure fixture uses memory thresholds of 85 and 80 percent and PSI thresholds of 10 and 5 percent. The engine never reads the developer computer's memory. A retry after allocation tells the hub that a process already exists. A renewal deadline is measured from the send time so a delayed response cannot extend ownership by its network latency.

## Test crosswalk

These are authored tests in `tests/placement.rs`. All execution outcomes are pending centralized GitHub-hosted verification at handoff.

| Reference behavior | Synthetic check |
| --- | --- |
| `lanes.rs` task turns and `sessions.rs` subtask maintenance | `explicit_lanes_session_roots_and_maintenance` |
| `drive.rs` direct and carried human messages | `the_reserved_place_accepts_people_and_their_carriers` |
| `runner.rs` active lanes, bot-only fallback and claim limits | `lane_refusal_retries_by_bot_and_expires` |
| `runner.rs` server rollback after opt-in | `rollback_drops_only_places_after_one_legacy_poll` |
| `runner.rs` lost claim during drain, replay identity and expiry | `drain_replay_discards_a_grant_and_never_creates_a_new_lease` |
| `execute/tests.rs` kept place, allocation, stop and release | `start_grant_ages_releases_and_reports_real_allocation` |
| `execute/tests.rs` memory and PSI admission | `independent_pressure_thresholds_survive_missing_samples`, `pressure_releases_a_grant_and_negotiates_older_wait_reasons` |
| `lease.rs` transient failure and a reasoned stop | `a_reasoned_stop_survives_a_transient_renewal_failure` |
| `execute/start.rs` deadline before start, plus malformed input control | `invalid_initial_lease_cannot_spend_a_cached_grant` |
| `lease.rs` definitive refusal while parked | `a_parked_grant_stops_on_definitive_lease_loss` |

The existing runner and pressure suites cover the full worker path for single-slot contention, keyed start retries, drain recovery and loss while waiting on a local slot.

## Differences and evidence gaps

- Claim capacity uses the supervisor's count of live workers with a two-per-place ceiling while negotiating managed lanes. This is more conservative than the reference when a physical slot is free despite many parked leases. Routine limits still use the existing local permit pool.
- The shared fixture takes injected memory readings. Host sampling, allocation-specific lazy Claude launch, OS-user contention, and checkout priority under concurrent maintenance are unproved. The synthetic worker launches its provider before the start acknowledgment, including Claude. It reports actual allocation.
- At cb616bd renewal shared the supervisor runtime. A follow-up adds an independent Tokio worker and client for renewals. Salvage of buffered output after lease loss and contention within the renewal worker remain unproved. Short synthetic leases cap the safety margin at one quarter of the lease. The normal initial and renewed margins are 15 and 10 seconds.
- The scripts use only disposable state, loopback HTTP and fake identities. No live account, production deployment or external artifact is required.

## Work record

One delegated Rust contributor began at 2026-12-28 12:29:02 UTC and finished this slice at 12:37:08 UTC, 486 elapsed seconds. Claim and start admission code and eleven tests were written by 12:36:29 UTC. The first edit to the turn worker missed the constructor field order and was reapplied with the correct context. There were no local builds, checks, lint runs or tests. First compile, passing turn, test results and CI retries await the coordinated runs. Model time, wait time, uncached input, cache reads, cache writes, output and cost are unknown. There were no additional delegated workers.

### Waiting for result acceptance

The [pinned lease incident](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lease.rs#L1-L6) involved eight finished turns. In the [hosted regression](https://github.com/ticoteam/runner-rust/actions/runs/52307955519) at cb616bd, `renewal_spans_unaccepted_completion_and_stops_before_the_next_turn` runs the development executable against a real loopback HTTP hub. The hub checks the result text, event count and completion key, then holds the response through two later renewals before accepting it once. Another turn on the same lane keeps the supervisor running for 1.2 seconds, more than three renewal intervals for the first turn. No late renewals arrived. The five-second guard fits inside the request deadline. This schedule does not require a retry. The separate lost-response test exercises replay. A waiting HTTP future lets other tasks run, so this evidence alone leaves runtime starvation open.

At de4b953 both that regression and `renewal_and_stop_do_not_need_a_free_turn_worker` passed on [x64](https://github.com/ticoteam/runner-rust/actions/runs/52309081236) and [ARM](https://github.com/ticoteam/runner-rust/actions/runs/52309081305). The second test uses synchronous loopback HTTP inside a one-thread Tokio runtime. Without a single await on the main thread, the new lease executor must send the due renewal and pass the exact stop reason back to the waiting turn. Expiry alone would fail the assertion. All turns on one supervisor share a single independent worker and client. The [paired measurements](barrier.md) include that extra worker.
