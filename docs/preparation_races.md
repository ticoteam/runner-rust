# Start reservations during checkout

Assignment 136 compares the [pinned preparation tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L1131-L1417)
and [checkout waits](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L7156-L7409)
with the independent Rust worker.

## Decisions

[Turn execution](../src/turn.rs) keeps the initial place during 1,500 ms
of preparation. When the timer expires, [admission](../src/placement.rs)
returns the local permit and discards the grant. The worker polls the
release request and the existing checkout future together. This lets Git
finish with its locks in scope even when the hub is slow or refuses the
release. A release error takes precedence if checkout also fails. The
worker asks again after successful preparation, before account activation.
It still checks admission before launch.

A stop or planned drain can abandon the release response. Checkout receives
the same control signal. A stop in the release response also wakes checkout
and preserves an earlier stop, drain or lease loss. A pending start decision
has separate [drain coverage](../tests/drain_start.rs).

## Evidence at handoff

All seven [Linux tests](../tests/preparation_races.rs) await hosted
verification. Each runs a worker with a temporary store and a loopback hub.
An absent template makes the catalog report a missing fixture while holding
its repository lock. The hub can withhold that reply independently of
reservation traffic. Successful starts run the bundled Pi script. For every
accepted completion the tests compare event sequence, reply text, outcome,
yield, SQLite phase, checked acknowledgement count and saved body.

| Pinned test in execute/tests.rs | New check and scope |
| --- | --- |
| `preparation_keeps_a_place_and_only_a_blocked_lane_releases_it` | `immediate_and_short_preparation_keep_the_claim_grant` admits a turn with no wait. `blocked_lane_progresses_during_release_then_waits_for_a_fresh_grant` holds a repository lock, takes the returned permit for a peer and requires a fresh grant after one denial. |
| `preparation_inside_the_grace_keeps_its_place_and_longer_work_gives_it_back` | The same pair checks a pending report after advancing Tokio by 500 ms, then a separate wait exceeding 1,500 ms. |
| `the_owners_turn_limit_decides_how_many_starts_this_computer_admits` | `owner_limit_below_and_above_capacity_gates_the_next_request` applies limits of one and three to a two-place engine. A pending peer cannot ask under the first limit and receives a place alongside two holders under the second. The test changes the permit pool directly. |
| `failed_start_place_release_finishes_inflight_preparation_before_returning` | `refused_release_finishes_failed_preparation_before_returning` answers release with 409 while the report remains pending. An unseeded worktree fails next. The worker returns the original refusal without another reservation, activation or start. |
| `a_stop_ends_a_wait_for_the_checkout_and_begins_no_further_preparation` | `stop_interrupts_checkout_without_waiting_for_the_release_reply` stops a main checkout under a held lock and checks the reason. `a_stop_in_the_release_response_prevents_more_preparation` interrupts a blocked catalog lookup directly from the response. |
| `drain_cancels_the_fresh_start_grant_after_placement_finishes` | `drain_returns_a_blocked_task_or_a_pending_regrant_once` withholds the fresh reservation reply and requires one planned handback without activation or start. |
| `drain_execute_returns_a_prestart_checkout_wait_and_releases_its_lane` and `drain_keeps_returning_a_task_claim_canceled_at_its_worktree_git_lock` | The other branch drains a task while the fixture repository lock remains held. This checks worker settlement and permit release. Supervisor lane reuse and a distinct worktree Git lock remain unproved here. |

The blocked catalog case renews an eight-second lease after the two-second
synthetic start window while release is pending. This covers the shared
reservation behavior of `initial_publish_push_wait_releases_start_reservation_past_start_seconds`,
`task_worktree_git_wait_releases_start_reservation_past_start_seconds`,
`refresh_checkout_git_wait_releases_start_reservation_past_start_seconds`
and `worktree_retry_and_checkout_fallback_release_start_reservation_past_start_seconds`
only. Separate push, Git and fallback locks, server expiry at 181 seconds,
copy serialization and `cold_checkout_serializes_to_one_and_hands_back_on_timeout_unstarted`
remain outside these tests. The existing [checkout test](../tests/checkout_turn.rs)
runs a real fixture checkout after a wait. None of these schedules uses a
live account or remote repository.

## Work record

One contributor started around 17:06 UTC on 2026-12-28. The first clock
reading was 17:07:24 UTC. At 17:11 UTC code and tests were ready for the
coordinator. No nested contributors, local builds, tests, formatting runs,
lint or human interventions. The targeted command on a trusted GitHub-hosted
Ubuntu 24.04 revision is `cargo test --locked --test preparation_races`.
First compile, passing turn, retries, model time, waits, uncached input,
cache reads, cache writes, output and actual cost are unknown.
