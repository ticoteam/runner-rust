# Warm process lifecycle

The comparison targets [keeper.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/keeper.rs) and [the heartbeat exchange](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1051-L1146). Tests use synthetic children and an in-memory stream. No provider accounts are involved.

## Ownership and reporting

An ended worker can move from a turn into the keeper. Its lane identifies the reusable process, its generation protects against a late lease revocation and its last attempt identifies the work that a person can stop. The heartbeat carries the sorted last attempt IDs in `kept_sessions` only while those parked children report background work. An answer with `end_kept` removes children still parked under the named attempts. A successful removal requests another heartbeat. A turn that has already taken the process owns it exclusively.

The active turn reads its buffered stream directly. Between turns a task polls the same stream, updating the set of outstanding tool IDs and dropping complete idle frames. Reclaiming the pipe takes the reader out of a shared slot before the next prompt is written. It does not wait for a newline. The same reader retains any partial frame. Removing a parked worker aborts its reader and hands its owned process to a detached cleanup task. The keeper records that task’s exit confirmation under the conversation slot.

The keeper checks liveness and expiry during maintenance, reporting and insertion. It checks the chosen entry again at reuse. A quiet process expires at 120 seconds. If work remains, the first check starts a four-hour pin and each successful renewal schedules another check after 120 seconds. Completed work disappears from reports before the next expiry check. After removing dead or expired processes the pool evicts the oldest when necessary, with a limit of at least eight or the configured capacity if greater.

## Scope by provider

* [Codex](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L1788-L1875) tracks tool IDs across item starts and completions. Child agents have their own status and thread IDs. Non-tool messages do not pin a process. Missing command completions can overstate activity because the synthetic runner lacks the terminal-list reconciliation request.
* [Antigravity](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs#L1396-L1444) tracks non-daemon commands and schedules through completion or failure. Reading child-agent records, waking a thread for late replies and holding idle permission requests remain gaps.
* [Claude Code](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L635-L636) expects background work to settle in the active turn. Its parked process reports no work. These tests do not establish shell or timeout parity. Pi shares the synthetic keeper here. The reference uses a separate pool.

The [parked protocol cases](parked_protocol.md) add selected idle replies. The synthetic implementation waits for the owned child. It does not rotate live credentials or prove that every descendant has exited before replacement. The supervisor checks its maintenance deadline when it regains control. A stalled network operation can delay periodic cleanup. The isolated generation methods remain available for the [existing model schedules](proof_fidelity.md). Those schedules alone do not establish the timed behavior below.

## Waiting for previous writers

The [stop registry](../src/lifecycle/stopping.rs) records separate watches for every generation. Acquisition waits outside the pool mutex, then checks again after each wake. A failed liveness probe or resume can create a new stop during acquisition. The wait includes those stops. A cancelled waiter leaves them in the registry. A closed watch without confirmation blocks reuse until restart. The six-second managed limit returns the turn without starting another writer. Shutdown allows two seconds for parked children to leave after EOF and a further bounded wait for outstanding cleanup. The idle capacity counts parked children only.

[605bffd](https://github.com/ticoteam/runner-rust/actions/runs/52378503701) passed the six additional tests under `stopping` in [kept_sessions.rs](../tests/kept_sessions.rs). They cover both stop orders, additional replacement during acquisition, concurrent pruning, failed resume and expiry, lost confirmation, and capacity eviction. These use controlled watches. The [owned process test](../src/turn/process.rs) covers retention of a held resource until the real child is reaped. The stuck process and arbitrary child tree cases of the pin remain open.

The follow-up uses the persistent binding slot for cleanup across changes of plan and keeps the rotating nonce for workspace selection. Identity checks still reject the wrong directory. The first two managed controls mistakenly used different synthetic provider cases and therefore selected different slots. The corrected controls, a separate conversation check and cancellation during cold replacement still need hosted confirmation. Early error returns can still rely on process drop and cannot guarantee the same observation. The pool assumes existing exclusive turn admission and does not handle two different bindings referencing an identical external transcript.

## Evidence

Run `cargo test --locked --test kept_sessions` in the trusted GitHub-hosted workflow. All six checks and the binary heartbeat cancellation test [passed at dbd7c10](https://github.com/ticoteam/runner-rust/actions/runs/52302281335).

| Test | Behavior exercised |
| --- | --- |
| `only_current_parked_attempts_can_be_ended` | Sorted reports, stale attempts and generations, active ownership, repeated cancellation and quiet children |
| `refused_handoffs_leave_the_parked_generation_intact` | Run, interrupt and lost-lease rejection, matching revocation |
| `expiry_applies_without_a_heartbeat_and_pin_renewal_is_bounded` | Paused clock, direct reuse expiry, short pin and four-hour ceiling |
| `prune_dead_children_before_evicting_the_oldest_valid_child` | Exited process, minimum capacity and oldest eviction |
| `late_completions_clear_the_pin_and_resume_preserves_the_partial_line` | Codex idle completions, partial line larger than pipe capacity, reclaim and EOF |
| `acp_schedules_and_non_daemon_commands_pin_until_their_own_end` | Overlapping operations, daemon exclusion, success and failure |

One contributor worked on this slice on 2026-12-28 UTC. Reference inspection was underway at 13:03:42 and the initial synthetic tests were written by 13:06:57. Exact start, model time, usage and cost are unknown. The previous keeper had a five-minute expiry on heartbeat responses and did not read late completions. Separating the process lookup key from the attempt and generation made the two cancellation races testable independently. Designing the reader exposed a second race where waiting for the first foreground read to reclaim the pipe could consume a reply to a new prompt. Reclaim now precedes any send. No local build, tests or lint were run for this slice.

## Codex effort and ambiguous admission

The managed fixture in [runner.rs](../tests/runner.rs) records the outgoing thread and turn methods. The child checks the effort in each turn/start before responding. The sanitized capture excludes that setting. The provider accepts both `reasoning_effort` and the older `effort`. The original reuse decision only compared the first field. The follow-up uses the same normalized value in the request, continuity descriptor and process decision. A change from high to xhigh must replace the process, resume the same thread and send one prompt. A change in spelling with the same value keeps the worker. This checks the outcome corresponding to the pinned `a_kept_app_server_is_kept_only_for_the_same_effort`, without inspecting a reference fingerprint.

A separate capture tests death before writing the new prompt and after the kept child reads it. In the latter case the synthetic child exits with status 7 before replying. The capture must contain one turn/start, the hub receives a failed result, and no replacement resends the prompt. This exercises the observed consequence of `a_turn_start_the_app_server_died_on_counts_as_sent`. The rewrite has no corresponding public sent flag. Neither test proves that a real remote provider performed work.
