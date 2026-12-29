# First sessions for fresh and forked jobs

On 2026-12-28 at approximately 14:31 UTC, one delegated agent reviewed the
pinned [release rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L161-L175),
[binding lookup](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L473-L515),
[thread start](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L735-L779)
and [confirmation](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L1094-L1119).

At 14:32 UTC the [planner](../src/continuity.rs) began distinguishing a
request to start independently from a request to discard the resulting
thread. A primary fresh or forked job can establish the first binding in its
scope. An existing thread makes the job a one-off. A fork parent named in
the claim can belong to a different room. Its name alone says nothing
about the destination's saved state.

The planner checks the destination in the same transaction that handles
epoch changes, computer fences and reservations. A legacy thread eligible
for adoption remains available to the next ordinary claim. A busy first
reservation still blocks another owner. The planner ignores release flags
for side sessions and exact continuations. Disposable chats retain no
thread. Codex and Claude receive fork instructions. Other providers start
fresh. Native rooms receive visible history unless cleared.

## Synthetic evidence

At 14:33 UTC six [Plan tests](../tests/first_session.rs) were ready for the
coordinated standard GitHub-hosted workflow. All were unverified at handoff.
The targeted command for a trusted revision there is
`cargo test --locked --test first_session`.

| Test | Expected behavior |
| --- | --- |
| `first_release_keeps_the_confirmed_thread_and_prompt_state` | Four runtime choices, independent start, exclusive reservation, stable key, provider ID and saved goal revision after acceptance |
| `continuation_takes_priority_and_never_starts_a_missing_thread` | A confirmed child survives an accepted capacity failure. Only its exact ID can resume, even with both release flags set. |
| `failed_start_rejection_and_clear_leave_no_first_binding` | Invalid parent, unconfirmed failure, rejected completion and late settlement after Clear cannot occupy a first slot. |
| `a_release_leaves_an_adoptable_legacy_thread_for_the_next_model` | A native root can replay visible history and leave an earlier conversation key unclaimed. |
| `side_sessions_and_source_continuations_ignore_release_flags` | Task fallback keeps its own thread. Exact source recovery leaves the main slot empty. |
| `stateless_chats_never_acquire_a_release_binding` | No fork instruction or binding survives a disposable chat. |

[Existing tests](../tests/continuity.rs) cover returning to a saved parent
and the synthetic provider commands. The [Pi migration fixture](../tests/pi_effort.rs)
uses a fresh opener for schema setup and must release that reservation
before reconstructing old rows.

## Limits

The rewrite checks the selected account, model and workspace slot. Its
scope can differ from the pinned runtime key. Unrecognized legacy keys and
unlisted historical Pi effort spellings remain gaps. A fork request in a
plan does not establish that a provider created the child. The rewrite
requires accepted settlement before a proposal becomes durable. Recovery
between provider confirmation and staging, live provider behavior and
cross-process contention remain unproved.

No nested agents or local checks ran for this assignment. Hosted outcomes
and retries belong in the coordinated run log. Separate model time, wait
time, cache reads, cache writes, uncached input, output and cost are unknown.
