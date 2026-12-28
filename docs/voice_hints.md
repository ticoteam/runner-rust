# Voice input hints and polling

This extends [resident calls](voice_turns.md) and their [recovery](voice_resume.md) with
the read timing of the pinned
[`events.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/events.rs)
and the retry in
[`client.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/client.rs).
The implementation in [`reads.rs`](../src/turn/voice/reads.rs) is independent.
Tests use synthetic questions, a loopback hub and the synthetic child.

## Behavior

| Situation | Next read of the call's inputs |
| --- | --- |
| Hub accepted `voice_inputs_v1`, stream heard within 25 seconds | 3 seconds after the last read began |
| Hint refused, stream down or stream quiet for 25 seconds | 400 ms after the last read began |
| Hint for this attempt and call, `ready` or `reset` | Immediately |
| Stream lost, or hub stops accepting voice hints | Immediately, then every 400 ms |
| Opening read answered, primer finished or question cancelled | Immediately |
| Answer finished normally | At the next hint or the current deadline |

A wake which arrives during a read is kept for the next wait. Several wakes in
that time cause one further read.

## Decisions

- The rewrite already routed hints and selected both intervals. It fixed the
  deadline when a read was answered. The deadline now follows the channel each
  time the call waits, so provider output during a reply also picks up a quiet or
  restored stream.
- The first read after the opening one is now immediate. The extra read after
  each normal answer is gone. Both match the pin.
- A single 429, 5xx or network failure previously ended the call. An input read is
  now repeated once after 1 to 1.2 seconds with the same idempotency key. A second
  failure ends the call. Refusals such as a stale lease are never repeated.
- A question found by a busy read after the reply finished is read again as
  `ready` before it is admitted. The pin admits it directly. This keeps the
  existing rule that only a ready read admits a question.

## Integration

The event listener now updates the shared stream state and notifies calls before handing frames to the supervisor. Older frames can identify the attempt with `run_id`. Screen and claim polling remain with the supervisor. A full supervisor queue can still delay subsequent frames.

## Checks

All checks await hosted execution. Nothing was compiled, formatted or run during
this assignment. Run `cargo test --locked --test voice_hints` and
`cargo test --locked --lib turn::voice` on a trusted standard GitHub-hosted
worker, then repeat the `voice_turns` and `voice_resume` tests.

| Pinned test | Rewrite test |
| --- | --- |
| `events.rs` `voice_inputs_wake_only_the_named_attempt_and_call` | `voice_notice_is_scoped_and_unregisters_on_drop` in [voice.rs](../src/turn/voice.rs), and both `*_call_polls_through_a_drop_and_backs_off_after_reconnect` tests |
| `events.rs` `a_voice_hint_wakes_the_session_before_its_backstop_from_every_server_that_sends_one` | Both `*_call_polls_through_a_drop_and_backs_off_after_reconnect` tests for `attempt_id`, `an_older_hub_can_name_the_attempt_run_id` for `run_id` |
| `events.rs` `voice_inputs_back_off_only_while_hints_are_pushed` | `reads_slow_down_only_while_hints_can_arrive`, `a_hub_that_refuses_voice_hints_keeps_the_fast_poll` |
| `events.rs` `voice_inputs_poll_after_a_drop_and_fetch_on_reconnect` | `a_drop_and_a_reconnect_each_cause_one_immediate_read`, `codex_call_polls_through_a_drop_and_backs_off_after_reconnect`, `claude_call_polls_through_a_drop_and_backs_off_after_reconnect` |
| `client.rs` `a_5xx_then_success_retries_with_the_same_idempotency_key` and `retries_stop_after_the_budget_and_a_cloudflare_title_is_kept` | `one_failed_read_is_repeated_with_its_key_and_a_second_ends_the_call`, for voice reads only and without the title |
| No direct counterpart | `an_abandoned_wait_keeps_its_deadline_and_follows_the_channel`, `a_slow_heartbeat_delays_neither_a_hint_nor_the_drop` |

The unit tests are in [`reads.rs`](../src/turn/voice/reads.rs) and use a paused
clock for exact intervals. The [process tests](../tests/voice_hints.rs) use real
time with wide margins: a hinted read must arrive within one second and a backup
gap must last at least 2.5 seconds.

## Limits

- The immediate read on reconnect is proved exactly only by the unit test. In the
  process test a 400 ms poll could hide a missing wake.
- The 25-second quiet limit, `reset` and a changed hub release have no process
  test. The first and last are covered by unit tests.
- An outage longer than one retry ends the call. The pin has the same budget.
- If a synthetic relay is also enabled for the same call, its waiting input
  request and the resident call share one listener. Either can take a hint. The
  other then waits for its deadline.
- This slice reads and writes no SQLite integers.
- Real networks, long outages, live audio and latency distributions are untested.

## Work record

One delegated agent worked on assignment 147 on 2026-12-28 and started no helpers.
Its first recorded clock sample was 17:42:47 UTC, during source review. The read
scheduler was written by 17:43:49 UTC and the process tests by 17:45:26 UTC. The
exact start, first compile, test outcomes, token usage, cache split and cost were
unknown at handoff.
