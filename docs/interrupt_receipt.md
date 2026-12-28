# Interruption receipts

When a provider ends its own turn as interrupted, the pinned runner stores one last row,
`diagnostic {"interruption_complete": true}`, after every row it drained first. The pinned hub reads that row
as proof that the provider's stream ended. It can then requeue a held-login fallback that produced nothing
(`empty_fallback_interruption` in `backend/execution_limits.py`).

The reference is
[drive.rs at c4cf6bd](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs).

The driver now stores the receipt and distinguishes a local interrupt request. Hosted verification is pending.

## Tests

Each test runs the real runner binary against a loopback hub with its built-in synthetic provider. It checks the
delivery journal, the saved completion, SQLite and the number of provider processes and starts.

| Rewrite test | Exact pinned test |
| --- | --- |
| `a_joined_text_row_precedes_the_provider_interruption_receipt` | `an_acknowledged_interruption_is_stored_after_the_rows_drained_before_it` |
| `an_acknowledged_interruption_is_the_last_durable_row` | `an_acknowledged_interruption_is_stored_after_the_rows_drained_before_it`; positive half of `only_an_acknowledged_interruption_records_the_terminal_recovery_receipt` |
| `a_stop_never_claims_the_provider_ended_the_turn_itself` | No exact match. Nearest: negative half of `only_an_acknowledged_interruption_records_the_terminal_recovery_receipt`, whose control is a completed turn, not a stop |
| `a_refused_result_keeps_its_receipt_and_is_never_sent_again` | No exact match. Nearest: `recovery_after_upgrade_skips_finished_history`, which covers only skipping finished history |
| `a_failed_state_write_keeps_only_the_rows_before_it` | `a_failed_drain_write_ends_the_drive_with_the_store_error_and_keeps_only_the_rows_before_it` |
| `a_killed_runner_replays_the_same_receipt_without_a_provider` | No exact match. Nearest: `recovery_keeps_a_result_saved_after_the_listing`, which covers only the saved result |

What each one establishes once it passes:

- **Last durable row.** The receipt appears once, after all drained rows, and the completion's `last_seq` counts
  it. A follow-up the provider accepted but did not read stays in `undelivered`.
- **Stop.** A turn stopped by this runner has no receipt, whether the provider confirms the interrupt or is
  killed after the grace period.
- **Refusal.** A validation refusal fences the attempt as refused and keeps its saved result. A stale lease
  fences it as lost. Both become `historical`, and a restart sends nothing for either.
- **State write failure.** If the write before handover fails, there is no receipt. If the write after the
  provider's end fails, the receipt is kept. A restart then posts one interrupted result without a provider.
- **Restart after a kill.** The upload is repeated with the same key and body, followed by the saved completion.
  No second provider starts.

## Driver

The adapter tracks an outstanding stop request. The driver appends the diagnostic after preceding rows and propagates the store error if it cannot append. The matching reference processes the normal completed event in drive.rs and returns separately for local stops.

## Differences from the pin

- **State write errors are wider here.** One failed local write closes the supervisor and the runner exits
  nonzero. The turn is settled at the next start. The pinned drive returns the store error for that turn.
- **A follow-up can go unnamed.** If the write before handover fails, no input row survives, so the recovered
  result does not list that follow-up in `undelivered`. The test records no expectation for this. Saving the
  input as received before handover would close it.
- **Goal-cap pauses.** The pin can store a receipt after its own goal-cap interrupt. The change above would not.
  Those results are `completed`, which the pinned hub check ignores.

## Limits

- The additional `interrupted-fragments` child writes two deltas and the end in one pipe write. The paired test checks one joined text row before the receipt.
- Voice turns handle their end separately in `src/turn/voice.rs` and are not covered.
- Only the Codex synthetic protocol is exercised. Process counts use `ps`, so the tests are Unix only.

SQLite integers are read as `i64` and converted with `usize::try_from`, as in `tests/drain_start.rs`.

## Record

- 2026-12-28 19:23 UTC: source review under way.
- 2026-12-28 19:27 UTC: `Worker::apply` rechecked in the shared worktree; the receipt is still missing.
- No build, test, lint or format was run locally.

Suggested hosted command, after the driver change:

```sh
cargo test --locked --test interrupt_receipt --test cut_steer --test drain_start --test runner
```
