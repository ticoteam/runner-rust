# Pi requests, usage and late steering

Assignment 160 compared request pricing, usage totals and steer delivery with
the pinned [Pi host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs).
All fixtures are synthetic and every hub is loopback.

## Findings and decisions

Pi reports usage once when an assistant message ends. The adapter already sent
one `requests` row for each of these messages: input with cache writes, cache
reads, then output. The existing [meter](../src/meter.rs) keeps those rows
next to the totals and needed no change. Live samples, the `turn_end` copy and
messages from other roles add nothing.

One defect was found. The adapter read a count only if it was a nonnegative
integer or an unpadded string, so `5000.0` or `" 4 "` became zero and the
request went unpriced. The pin truncates fractions, trims strings and reads
`true` as one. `usage_fields` in [pi.rs](../src/providers/pi.rs) now uses the
shared parser with those rules. Integer counts produce the same events as
before. A hub without the usage features still gets the legacy totals, with
cache writes left in input and no request rows.

Late steering needed tests but no code change. The pin lets a new turn start
while an earlier steer is unanswered, so it checks under a lock that no newer
turn is running before it sends `clear_queue`. Here one owner drives the
adapter. A settled turn stays active until its steer is resolved, and a new
turn cannot start during that wait. The input is still delivered once and the
next turn's queue is never cleared.

## Evidence map

| Rewrite test | Pinned test in hosts/pi.rs | Scope |
| --- | --- | --- |
| `each_assistant_message_is_one_request_and_the_requests_add_up_to_the_totals` | `each_assistant_message_is_one_priced_request_and_they_add_up_to_the_totals` | The pinned token values plus a cache write, through the adapter and meter. Repeated samples and the legacy report. |
| `usage_names_and_number_forms_all_count_toward_the_same_request` | Usage assertions in `models_efforts_usage_and_keys_follow_the_python_host` | Both pinned examples, floats, padded strings, a negative and a boolean. |
| `only_a_request_that_used_tokens_is_priced_after_a_gateway_failure` | No dedicated test. Follows the pinned `on_event` | Zero usage, a partial gateway reply and failures that spent tokens. |
| `a_managed_turn_completes_with_every_request_only_when_the_hub_reads_them` | `each_assistant_message_is_one_priced_request_and_they_add_up_to_the_totals` | The shipped command and its completion body, with and without the usage features. Needs the `pi-requests` synthetic case. |
| `a_steer_answered_late_is_delivered_once_and_never_clears_the_next_turn` | `a_steer_acknowledged_after_a_newer_turn_starts_is_delivered_once_and_clears_nothing` | Adapter equivalent. The new turn waits for the answer instead of overtaking it. Replayed answers are ignored. |
| `a_steer_left_unanswered_by_a_stop_cannot_touch_the_next_turn` | Same late steer test | After Stop, late steer and clear answers send nothing and record nothing. |
| `a_steer_that_may_not_be_sent_leaves_no_request_behind` | `an_ask_whose_check_fails_under_the_lock_is_never_sent` | Adapter equivalent for idle, settled, compacting and stopping turns, and for a second ask while one is pending. |

The first four are in [pi_requests.rs](../tests/pi_requests.rs). The last three
are unit tests in [pi.rs](../src/providers/pi.rs), because they check private
request state and input records.

## Limits

- There is no lock or concurrent caller in this adapter, so the pinned lock
  schedule has no direct equivalent. The tests cover its outcomes.
- A new turn waits up to the driver's 120 second steer deadline for a missing
  answer. The pin can start it at once.
- If Stop ends the turn before the steer is answered, the input returns as
  undelivered. The pin counts it as delivered if a newer turn is already
  running on that process. The managed runner retires a stopped process, so
  that schedule does not arise here.
- A negative count is skipped in favor of the next field name. The pin keeps it
  in the event and its meter treats it as zero.
- Usage from automatic compaction is not reported, as in the pin.
- Real provider usage and prices were not checked.

## Record

One subagent worked on this slice with no delegates. On 2026-12-28 the first
clock observation was 18:15:27 UTC. Source and tests were written by 18:17:25
UTC and this page followed. No local build, test, lint or format command ran.
All seven tests are pending the coordinated GitHub-hosted run. First compile,
model time, token usage and cost are unknown.
