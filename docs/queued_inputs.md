# Queued inputs at an interruption

A person can send a follow-up while a turn is running. This covers what
happens to it when the turn ends first, through a lost lease or a stop.
The reference is `runner-rs/src/drive.rs` at
`c4cf6bd11319fd042c6d2156ad8bdc991ba35327`. The Rust code is
[src/turn/inputs.rs](../src/turn/inputs.rs) and the tests are
[tests/queued_inputs.rs](../tests/queued_inputs.rs).

## Tests

| Rewrite test | Pinned test |
| --- | --- |
| `refused_and_waiting_inputs_survive_a_lost_lease_without_another_turn` | `inputs_a_steer_refused_start_no_new_turn_after_the_lease_is_lost` |
| `stop_records_the_message_pi_queued_and_starts_nothing_for_it` | `a_stop_on_a_pi_turn_records_the_message_pi_had_queued_and_starts_no_turn_after_it` |
| `an_acknowledgment_refused_as_stale_still_reads_out_the_turn` | None. It follows the `stale_lease` branch of the pinned `settle!` macro. |
| `cleared_messages_are_kept_whole_without_our_framing` (unit) | None. It checks the notice's wording. |

The three process tests run the real executable against a loopback hub and
its built-in synthetic child, in a temporary folder. The pinned tests call
the drive function directly with a prepared event channel.

## Gaps found by reading the code

1. If the lease was lost while one steer was unanswered, any follow-up
   waiting behind it was dropped from the result. The `refuse-late` case
   covers this. In `refuse-hold` the refusal comes first, as in the pin.
2. Pi acknowledges a steer when it queues it, so the hub never sends that
   message again. The adapter discarded the queue Pi returned on a stop,
   which lost the message. It is now recorded whole as a `diagnostic`.
3. An acknowledgment refused with `stale_lease` ended the attempt without
   a result. The pin reads out the remaining answer first.

## Decisions

- After a lost lease the runner sends no input, acknowledgment or input
  read. A response that has already arrived is still kept.
- A follow-up the provider records during that last read is marked
  `applied` and is not reported undelivered, as in the pin.
- All other follow-ups are marked `carried` and listed in `undelivered`.
- The stop notice uses the pin's heading. It removes only the framing this
  runner added, so the row shows the sender and the original text.
- The tests read SQLite integers as `i64`, compare through
  `usize::try_from` and bind row counts through `i64::try_from`.

## Limitations

- The pin redacts the notice with the attempt's redactor. This rewrite has
  no such filter on turn events, so the text is stored as it was sent.
- Pi's reply can include text the runner steered itself, such as restored
  instructions after a compaction. It is recorded like any other message.
- If Pi never answers the clear request, there is no text to record.
- If the lease is lost just after a carried follow-up starts its own turn,
  the earlier answer has already been cleared. If Pi or Codex accepted
  that prompt during the last read, it is still reported undelivered.
- A stop in these tests comes from a renewal response. A lost lease comes
  from a refused renewal or acknowledgment, not from an expired clock.

## Integration

The managed driver drains any immediately available poll when authority lapses. It reads buffered answers without initiating another steer or acknowledging another input. A stale acknowledgment stops the loop and records any other inputs already read by the provider. Pi now reports cleared messages during Stop. The child fixtures include refusal before and after loss, plus a Pi that would act on any queue left behind. Hosted verification is pending.

## Work record

Assignment 155, one contributor, no nested agents. First clock reading
2026-12-28 17:54:22 UTC. The tests were written by 17:58:10 UTC. No local
build, test, lint or formatting ran. Token usage, model time and cost are
unknown.
