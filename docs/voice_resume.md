# Recovery of synthetic Codex voice calls

This extends [resident calls](voice_turns.md) with the Codex recovery path of
[`execute/turn.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L613-L619),
[`execute/voice.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/voice.rs)
and the [synthetic upstream fixture](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/tests/fixtures/codex/voice.py).
The independent implementation exercises text frames in the closed runner with a
loopback hub, fixed child cases, temporary storage and synthetic grants.

## Behavior

The runner admits a Codex thread before sending input. Only a completed primer
establishes a call checkpoint. The isolated SQLite table stores a digest of the
call scope, a random owner and the provider thread identifier. The scope includes
the job, conversation, bot, configured session and account identity, and worktree.
The digest excludes the attempt ID so a replacement claim can find the checkpoint.
No transcript, primer, notes or question IDs are added to this table. A later
owner fences older writes and deletes.

A warm child exit returns an interrupted completion with `yielded` set. The hub
can send a new claim. On a successful resume the runner reads `voice=busy`,
skips the primer and includes the current notes with the first question. If the
saved provider thread is refused and the adapter opens a new one, the call reads
`voice=restart`. The hub must supply a fresh primer. The runner omits the old
header, uses the replacement notes stamp and updates the checkpoint only after
warm-up. A closed call removes its checkpoint. Stopping or losing the lease
preserves an established thread for recovery.

## Checks

Run on a trusted standard GitHub-hosted worker with `cargo test --locked --test voice_resume`,
`cargo test --locked --lib turn::voice` and `cargo test --locked --test voice_turns`.
These checks passed on the hosted 8d5be66 revision.

| Check | Evidence sought |
| --- | --- |
| [`only_a_completed_primer_survives_and_close_retires_the_call`](../tests/voice_resume.rs) | Separate runner processes, cold failure, warm exit, ordered event acknowledgement, job isolation, thread ID reuse, current notes, no repeated primer, close and fresh reuse of the call ID |
| [`missing_rollout_requires_a_new_hub_primer`](../tests/voice_resume.rs) | Reject an absent replacement primer, use fresh instructions without the original header, suppress already-stamped notes and deliver exactly one answer |
| [`only_the_latest_owner_can_warm_or_retire_a_call`](../src/turn/voice/resume.rs) | Reject stale promotion and deletion, isolate subscriptions and ignore an injected thread setting |
| [Resident call regressions](../tests/voice_turns.rs) | Normal Codex and Claude output, replacement, close, subscription gating and lease loss |

## Remaining gaps

The fake provider checks the requested inputs and thread identity. It does not
store or restore a real provider transcript. The process tests restart the runner
between claims after a child exit. An abrupt runner kill during checkpoint writes,
the pinned idle-exit and crash-during-interrupt schedules, ten-second start
acknowledgement and two-second interruption timeouts, and per-question usage
after recovery still need separate evidence. Provider refusal retries and the
exact exit diagnostics can differ. The hub owns question redelivery across claims.
Duplicate suppression remains local to one call loop. A call with no subsequent
close may retain its checkpoint. Claude context restarts and live services are
outside this Codex path.

## Work record

One delegated agent worked on assignment 80. Initial source inspection preceded
the first recorded UTC observation at 2026-12-28 14:43:03. Implementation and
test writing reached handoff by 14:47:40 UTC. The parent coordinates formatting,
hosted compilation, tests and retries. No local verification ran for this slice.
The exact start, first successful compile, working turn, wait time, aggregate
usage, cache splits and cost were unknown at handoff.

At 8d5be66 [x64 verification](https://github.com/ticoteam/runner-rust/actions/runs/52319948773) and [both ARM jobs](https://github.com/ticoteam/runner-rust/actions/runs/52319948832) passed.
