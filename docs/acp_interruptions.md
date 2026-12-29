# Antigravity failures and interruptions

Assignment 152 compares [the pinned Antigravity host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs)
with the synthetic [ACP adapter](../src/providers/acp.rs), its
[outcome rules](../src/providers/acp/outcome.rs) and its
[step log](../src/providers/acp/steps.rs).

Hosted verification is pending.

## Behavior

Only one exact stdout prefix, `Open the following link to authenticate
the ACP server: `, is a sign-in prompt. It fails a turn that uses the
default Google account method, during setup or a prompt, and the link is
never kept. The API key and agent platform methods ignore it. Any other
line with a link is an ordinary banner, and reply text is never read as
a sign-in. More than 100 lines that are not JSON also end the turn.

When a prompt ends, the last step recorded since it began can turn a
normal end into a failure:

- A quota reason gives a usage limit, with the most specific reset named.
- A rejected thinking signature discards the saved conversation.
- An account that needs verifying gives `verify_url`. The link must be on
  a Google host. If it is not, or holds a configured secret, it is empty.
- A 404 after the model answered sends `continue` once in the same
  conversation. A 404 before any answer says that the model is unknown or
  not allowed. Usage from both prompts is reported in one event.
- Only 429 and 401 set a structured class and code. Other API errors stay
  unclassified. An overloaded model is marked as a capacity limit.

A stop requested by a person always ends as interrupted. It is never
continued or changed into a failure. A cancellation that agy reports by
itself can still fail with a recorded cause. An output token limit, a
request limit or an `error` stop fails the turn without reading the step.
Silence reads the step before it gives the generic message.

On process exit, only a line that starts with `Error:` can classify the
login. A similar line from a child tool cannot.

## Evidence

All [integration tests](../tests/acp_interruptions.rs) drive the adapter
with synthetic frames. The case `acp-steps` accepts a `fixture_step`
update with an integer step type and opaque text up to 64 KiB.

| New test | Pinned test |
| --- | --- |
| `the_sign_in_prompt_ends_a_google_account_turn_at_any_stage` | `a_sign_in_agy_has_not_got_fails_the_turn_as_one` |
| `ordinary_links_and_other_sign_in_methods_do_not_end_the_turn` | `a_key_or_google_cloud_turn_keeps_its_method_and_a_sign_in_link_does_not_end_it` |
| `refused_requests_name_a_missing_sign_in_but_not_a_network_fault` | `a_sign_in_agy_has_not_got_fails_the_turn_as_one`, `signed_out_ignores_oauth_network_and_dns_errors` |
| `the_last_recorded_step_can_fail_a_normal_end` | `an_error_the_session_log_records_fails_the_turn_agy_ended_as_an_answer` |
| `an_account_to_verify_keeps_its_link_in_a_separate_field` | `a_google_account_to_verify_fails_the_turn_as_a_sign_in_with_its_link` |
| `only_a_google_host_is_passed_on_for_verification` (unit) | `a_validation_required_refusal_is_read_with_its_link` |
| `an_answer_lost_to_a_404_is_continued_once` | `a_404_after_the_model_answered_is_continued_in_the_same_conversation_and_one_before_fails` |
| `a_continued_turn_reports_the_usage_of_both_prompts_once` | `a_continued_turn_counts_both_prompts_tokens_however_it_ends` |
| `a_requested_stop_is_neither_continued_nor_turned_into_a_failure` | `a_stop_before_the_continuation_ends_the_turn_without_sending_it`, `a_stopped_turn_is_cancelled_in_agy_and_its_process_kept` (cancellation only) |
| `a_recorded_quota_keeps_the_most_specific_reset` | `a_quota_failure_keeps_the_reset_agy_named`, `a_quota_error_sent_as_json_keeps_its_reset` |
| `a_typed_refusal_yields_only_to_a_specific_other_cause` | `a_quota_failure_keeps_the_reset_agy_named`, `agys_quota_notice_as_reply_text_fails_the_turn_on_its_usage_limit` (refusal only) |
| `an_answer_cut_short_is_a_failure_whatever_the_step_says` | `a_turn_cut_short_fails_and_a_tool_seen_only_in_an_update_still_ran` (stop reasons only) |
| `a_refused_prompt_separates_capacity_from_the_logins_quota` | `antigravity_429_quota_and_auth_refusals_emit_structured_failure_codes` |
| `capacity_words_yield_to_a_quota_or_reset` (unit) | `antigravity_429_quota_and_auth_refusals_emit_structured_failure_codes` |
| `only_the_clis_own_error_line_classifies_an_exit` | `a_quota_body_after_agy_exits_keeps_its_reset`, `antigravity_429_quota_and_auth_refusals_emit_structured_failure_codes` |
| `a_silent_prompt_reports_its_recorded_cause` | `a_prompt_agy_goes_silent_on_fails_and_its_process_goes` (cause only) |
| `a_flood_of_lines_that_are_not_frames_ends_the_turn` | No named pinned test. It covers the line limit in the pinned reader. |

Quota notices sent as reply text keep their
[existing coverage](../tests/agy_usage.rs). The `junk`, `quota` and
`question` cases in [the replay suite](../tests/providers_replay.rs) must
still pass unchanged.

Targeted hosted command for a trusted revision on standard GitHub-hosted Ubuntu x64

```sh
cargo test --locked --lib --test acp_interruptions --test agy_usage --test agy_silence --test agy_sessions --test acp_selection --test providers_replay
```

## Shared handling

The driver drains banner failures immediately, keeps setup failures without requiring a successful session ID and uses the Antigravity exit decoder. The managed completion test `failure_details_and_limit_resets_are_negotiated_separately` exercises four combinations of server support for structured failures and reset timestamps. As in the pinned drive, verification links remain local. A structured rejection informs the account registry. The driver only retains fixed stderr labels. Error classifications available solely from stderr remain open for the managed path.

## Differences and limits

- The adapter reads a disposable SQLite fixture, not a provider home.
  Discovery of the native log and its real payload format are untested.
- Unstructured request errors keep the local fallback classes, because
  replacing a conversation that cannot resume depends on them.
- `auth_rejected` on a verification failure is a local field.
- Reset times are whole seconds in UTC, rounded up.
- An exit reports a numeric code, never a signal name. A clean exit
  during a prompt has no `exit_code` field.
- Stderr is not added to failures other than a process exit.
- These tests do not cover managed settlement, account parking, process
  death or live service behavior.

UTC checkpoints on 2026-12-28: source review 17:47:32, adapter edits
reviewed 17:52:04, first tests 17:53:33, remaining tests and this
document after 17:54:57. One delegated agent and no nested agents. Token
use, cost and hosted results were unknown at handoff.
