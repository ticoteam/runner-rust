# Recovering an unread Codex follow-up

The [managed restart test](../tests/input_recovery.rs) covers a process
death between Codex accepting a steer and recording the user's message.
The runner loses the in-memory list of pending follow-ups at that point.
The rewrite uses the persisted input phase to include the unread message ID
in the interrupted completion. The hub can then identify the message that
still needs delivery.

## Reference comparison

The [pinned interruption tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L5770-L5875)
require an unread follow-up to appear in `undelivered` without an input
acknowledgment when a stop or drain interrupts a live turn. The rewrite
tests those controls separately in [cut_steer](cut_steer.md).

Abrupt death takes a different path. The pinned
[startup loop](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L631-L665)
requests recovery with the reason “Runner restarted during execution”.
The [state transaction](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/state.rs#L457-L501)
preserves an existing completion. For an unfinished turn without a saved
result it creates an interrupted completion with that text, the highest
event sequence and an optional burst checkout flag. It does not recover
unread IDs there. Including `undelivered` after this crash extends the
live-turn behavior to startup and differs from the pinned wire result.
The native rewrite also stores a local reason in `error` and can translate
it to `text` for upload. The test leaves the wording unconstrained.

## Expected evidence

`restart_carries_accepted_unread_input_exactly_once` has one 30 second
deadline. All three invocations of `run --once` use one temporary
configuration, one state directory and one loopback hub.

1. The hub hands out a single task and offers `m-next` on every input
   poll. The synthetic `cut-unread` child accepts the steer and withholds
   the read receipt. A read-only SQLite query gates the kill on the
   specific input reaching `steered`. The test kills and reaps only its
   disposable runner. The pending file must exist with no completed file,
   completion request or input acknowledgment.
2. The first restart must post one completion under `complete:a-crash`,
   with outcome `interrupted`, exactly `["m-next"]` in `undelivered` and
   the hub's last event sequence. No local `error` field may reach the hub.
   The pending file must be gone, the completed file must match the
   `synced` SQLite completion, and the input phase must be `carried`.
3. The next restart must leave those checks true. Across both restarts,
   no new start, input poll, input acknowledgment or second completion
   may reach the hub.

The hub accepts the first completion and never reassigns the task. This
case does not cover lost receipts, a crash during recovery, multiple
inputs, provider reads before a crash, or later redelivery by the hub.
It measures hub requests and durable state. There is no surviving provider
capture to check frames after the kill. Live services and execution of
the pinned runner are outside this test.

## Work record

Assignment 96 used one delegated contributor and no nested agents. First
clock observation was 2026-12-28 15:23:13 UTC. Test handoff was at 15:25
UTC. No local build, formatting, lint or test ran. Hosted verification
is pending at handoff. Exact start, first compile, first working turn,
waits, model time, token categories and cost are unknown.

The [563bd28 Ubuntu x64 job](https://github.com/ticoteam/runner-rust/actions/runs/52326401982) and [both ARM jobs](https://github.com/ticoteam/runner-rust/actions/runs/52326402013) passed this regression on 2026-12-28. The same jobs checked a missing acknowledgment route, a transient refusal with identical retry, ownership conflicts and pruning. The fixture compares the durable completion with the wire for outcome, sequence and undelivered IDs. The local restart marker becomes wire text.
