# Replies after an Antigravity turn

Assignment 176. When a kept Antigravity process speaks or asks for a permission after its turn has ended, `Late` reports it to the hub once and holds the permission for the next turn. Hosted verification pending at integration.

`Late` does no I/O on the process. The parked reader passes it frames and writes what it returns.

## Tests

All rewrite tests are in [tests/late_reply.rs](../tests/late_reply.rs). They use typed frames and a loopback hub, and start no process. All rows await hosted CI.

Pinned tests are in [`hosts/antigravity.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs), except the first, which is in [`afterwatch.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/afterwatch.rs). The `hosts/antigravity.rs` tests drive a fake process through the keeper and a second turn. The rewrite tests cover only the state and the report, so those rows are partial until the driver is connected.

| Rewrite test | Exact pinned test | Scope |
| --- | --- | --- |
| `a_late_reply_is_reported_masked_under_its_attempt` | `a_late_reply_goes_to_its_attempts_wake_scrubbed_and_says_whether_the_bot_woke` | Adds a value split between chunks, a relay key and the idempotency key. `when_no_one_wakes_every_ask_is_refused` covers the hub's answer. |
| `a_finished_reply_wakes_once_and_keeps_its_process_for_that_turn` | `a_reply_agy_gives_after_its_turn_ended_wakes_the_thread_once_and_its_process_waits_for_that_turn` | Partial. Adds the 30-minute limit. |
| `an_ask_after_the_turn_waits_for_the_next_turn_to_allow_it_once` | `a_permission_agy_asks_after_its_turn_ended_waits_for_the_next_turn_which_gives_it` | Partial. Adds a question and a request with no one-time option, which are both cancelled. |
| `a_reply_still_being_spoken_holds_its_process_until_it_goes_quiet` | `a_late_reply_still_being_spoken_keeps_its_process_past_the_idle_time` | Partial. Adds the 20-second quiet limit. |
| `words_after_an_ask_reach_the_wake_and_then_the_next_reply` | `what_agy_says_after_asking_reaches_the_thread_in_the_wake_and_the_next_turns_reply` | Partial. |
| `when_no_one_wakes_every_ask_is_refused` | `when_the_hub_wakes_no_one_a_permission_agy_asks_after_its_turn_is_refused` | Partial. Adds a refusal not yet written when the next turn starts. |
| `a_reply_cut_off_by_the_next_turn_starts_that_reply_instead` | `a_late_reply_cut_off_by_the_next_turn_starts_that_turns_reply` | Partial. |
| `an_untitled_ask_is_still_named` | `a_permission_agy_asks_with_no_title_is_still_named_in_the_wake` | Partial. |
| `speaking_on_does_not_delay_the_wake_for_an_ask` | `agy_speaking_on_after_it_asked_does_not_hold_back_the_wake` | Partial. |
| `words_after_the_wake_are_masked_with_the_earlier_attempts_values` | `what_agy_says_after_its_wake_reaches_the_next_turn_scrubbed_of_the_earlier_attempts_secrets` | Partial. |
| `a_failed_report_is_repeated_six_times_and_a_refused_one_never` | No direct test | Statuses 503 and 422. |
| `taking_the_process_back_does_not_cancel_a_report_already_sent` | No direct test | A retry continues after the next turn starts. |
| `a_restart_drops_the_reply_its_retries_and_its_hold` | No direct test | Stops the runner's Tokio runtime between tries. The rule is stated in the pinned `late_reply` comment. |
| `limits_never_leave_part_of_a_value` | No direct test | Limits come from `LateReply` in `backend/models.py`. |
| `other_frames_are_left_to_the_parked_reader` | No direct test | Child sessions, thoughts, forms, responses and invalid IDs. |

## API

`runner_rust::turn::late_reply`

```rust
pub struct Late;
pub struct Handoff { pub replies: Vec<Value>, pub text: String }

impl Late {
    pub fn new(hub: Hub, attempt: &Value, session: &str, relay_keys: &[String]) -> Result<Self>;
    pub fn receive(&mut self, frame: &Value) -> bool;
    pub fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Value>;
    pub fn holding(&self) -> bool;
    pub fn finish(self) -> Handoff;
}
```

The report is `POST attempts/{id}/late-reply` with `{text, asked}` and the key `late-reply:{id}`.

## Behavior

1. **When it is sent:** 2 seconds after the reply's usage update, after 20 quiet seconds without one, or 2 seconds after the first ask. Speaking on cannot delay a report that names an ask.
2. **How long the process stays:** up to 30 minutes from the first words or ask. Nothing extends that. If the hub says no one woke, the hold ends and every ask is refused.
3. **What the next turn gets:** answers to the held asks, and any words that were not in the report. If that turn starts before the report goes, there is no report and the turn's reply starts with those words.
4. **Restart:** nothing is stored. A kept process ends with its runner, so the reply, its remaining tries, its asks and its hold end too. This matches the pin. It differs from command reports, which are stored. There is no SQLite here, so the integer rule in `AGENTS.md` has nothing to apply to.
5. **Retries:** up to six tries, 10 seconds apart, for network failures, 429 and 5xx. The body and key are the same each time. Any other refusal ends it.
6. **Logs:** the module logs nothing and its types have no `Debug` output, so it cannot print a reply or a title.

## Differences from the pin

- The pin cuts text and titles before scrubbing, so a value that crosses the cut can lose its end and go out unmasked. Here the text is masked first and then cut.
- At most 10 asks are held. The hub refuses a report naming more than 10, which would lose the reply too. The parked reader refuses any further ask.
- The pin logs the hub's detail when it refuses a report. Nothing is logged here.
- Masked values read `[redacted]`, as in command reports.

## Managed integration

The managed driver attaches Late to parked primary ACP sessions. Reclaim delivers outstanding permission responses and prefixes any unreported text. Managed timing and shutdown coverage remain open.

## Limitations

- Keeper, process and next-turn behavior are unproved until these hooks exist and run.
- If all six tries fail or the hub refuses the report, its words are lost. Asks stay held for the next turn. The pin does the same.
- If a reply was accepted but its answer was lost, the retry relies on the hub replaying the first answer for the same key. A plain second report gets `woke: false`, which would refuse the asks.
- A value split between the report and later words is not recognized in either part.
- Only `config.env` values and relay keys are masked. Other private text is sent as it is.
- Child agents still at work after the turn are not tracked here.

## Work record

One delegated agent, with no nested agents. Work was in progress at 18:49:36 UTC on 2026-12-28, and the first draft of the code and tests was written by 18:52:43 UTC. No local build, test, lint or formatting ran, so `rustfmt` may change line breaks. First compile, model time, waits, token and cache use, and cost are unknown.
