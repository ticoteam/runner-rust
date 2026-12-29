# Claude refusal and process failures

Assignment 139 ran approximately 17:16–17:26 UTC on 2026-12-28 with one delegated agent and no further delegation. The eight [adapter cases](../tests/claude_errors.rs) and one [pipe test](../src/turn/process.rs) await standard GitHub-hosted CI at handoff. No local checks ran. Separate model time, token categories and cost are unknown.

The [pinned host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L3941-L3979) determines failure fields before adding operator advice. Its [failure rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/failure.rs#L197-L278) distinguish an explicit status from a text-only refusal. The [implementation](../src/providers/claude/errors.rs) reads the optional synthetic version output from `synthetic_integrations.claude_version`. Only a version bearing Claude Code's own label can indicate a proxy mismatch. A bare wrapper version supplies no evidence. The original refusal remains in the event. The adapter neither probes nor updates an installed program.

The worker retains byte offsets and flags for fixed refusal strings. Other stderr still passes through the existing closed diagnostic vocabulary. An exit preserves the Unix signal as a negative code for Claude. Reaper errors deliberately replace the status path with `[redacted]` and omit arbitrary operating system text, including the raw error number. The fixed disk quota label survives and cannot classify a local filesystem failure as a provider limit.

## Evidence map

The names at right refer to the two source files at the linked pin. All cases use synthetic input.

| New case | Pinned cases and scope |
| --- | --- |
| `update_advice_keeps_the_refusal_and_structured_validation_wins` | `a_model_the_installed_claude_code_cannot_run_asks_for_an_update`, `a_turn_refused_for_an_old_claude_code_fails_saying_update_claude_code`, `an_unsupported_claude_version_is_not_retried` |
| `newer_local_version_points_to_a_proxy_and_wrappers_do_not_count` | `only_claude_codes_own_version_line_counts` and the proxy branch of `a_model_the_installed_claude_code_cannot_run_asks_for_an_update`, malformed controls and multiline text |
| `early_errors_take_precedence_over_result_then_fall_back_to_subtype` | Failure half of `a_zero_turn_error_before_the_prompt_is_still_the_turns_outcome`, error list order and `with_no_field_the_words_decide_as_before` terminal reason |
| `process_exits_publish_only_a_reason_and_a_signed_code` | `a_crashed_turn_keeps_stderr_out_of_failure_events` plus silent positive and zero exits |
| `root_and_reaper_failures_never_copy_paths_or_other_lines` | `claudes_refusal_to_run_as_root_is_the_turns_plain_reason`, `reaper_disk_quota_error_is_a_local_process_failure` with stricter path privacy |
| `authentication_marker_is_local_to_the_main_turn_and_yields_to_413` | `an_authentication_failed_turn_is_a_sign_in_to_renew_not_a_retry`, `a_failed_sign_in_asks_for_a_new_one_however_it_is_worded`, child and refresh controls |
| `gateway_cooldown_uses_either_result_or_errors_and_checks_bounds` | `a_gateway_429_fails_the_turn_as_a_limit_until_its_reset`, `a_gateway_cooldown_names_its_reset`, `an_empty_result_leaves_the_reset_to_the_error_text`, `a_429_finds_its_reset_in_any_wording_and_in_either_text` |
| `only_overload_marks_capacity_and_an_oversize_request_is_final` | `a_limit_shown_only_as_a_status_is_still_a_limit`, `a_request_too_large_is_not_retried_or_taken_for_a_limit`, status 402 of `provider_credit_refusals_are_recoverable_limits` |
| `claude_refusal_survives_split_reads_and_is_forgotten_on_reuse` | Partial `a_crashed_turn_keeps_stderr_out_of_failure_events` and `a_kept_claudes_stderr_is_scrubbed_of_each_turns_token` via duplex streams, diagnostic redaction and turn reset |

The tests inject exit codes and frames without running a provider or reaper. Real process signals, token changes in a parked process, late exit after an already published result, the missing-session restart branch and complete replay remain unproved here. A missing reason on an error frame uses a generic failure because the adapter settles the frame before process exit. The synthetic version input does not implement executable replacement detection or the version-gated model inventory in `a_computer_reports_the_claude_models_its_claude_code_can_run`. These tests cover selected structured errors. Other text-only heuristics and full rate-window accounting remain outside this change.
