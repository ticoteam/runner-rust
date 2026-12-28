# Antigravity prompt accounting, recovery and diagnostics

Assignment 119 compares the independent [ACP adapter](../src/providers/acp.rs)
with the pinned [Antigravity host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs).
All fixtures are synthetic. No native conversation files or sign-ins are used.

## Decisions

* Replies can arrive out of order. The adapter consumes each pending request ID once and waits for every prompt. Only the newest request can choose the outcome. A later steer supersedes an early failure while earlier requests remain open. The adapter keeps a single outcome and three saturating counters.
* Each successful RPC result contributes nonnegative input, cache reads and output. Integer strings permit surrounding whitespace, fractions truncate and booleans count as zero or one. Cache reads are included in input and reported separately. The existing meter splits them back out. As in the pinned host, cache writes and context samples do not contribute. A final RPC error, interruption or all-zero result produces no tokens event. A result with an output limit still reports the turn's usage before failure.
* An optional missing session can be replaced. A required continuation stops before a new session or prompt. On a replacement, [the managed turn](../src/turn.rs) rebuilds the prompt held for admission with [the history policy](../src/continuity.rs), including the bot's earlier public replies. It sends one prompt. The provisional session becomes durable after an update showing work or a successful result. Refusal or exit before work restores the old binding.
* [Diagnostics](../src/providers/acp/diagnostics.rs) mask complete question text, error messages and skipped output before applying character bounds. Only the message can be quoted. Error data can supply quota timing or identify transient Google transport failures. The mask checks common credential shapes and literal values of at least eight characters under token, password, secret or API key names in fixture settings. No process environment is read or set by this code.

## Evidence

The following [adapter tests](../tests/agy_usage.rs) and [managed restart case](../tests/acp_selection.rs) await coordinated GitHub-hosted verification. A targeted hosted command is `cargo test --locked --test agy_usage --test acp_selection --test extra_frames --test providers --test providers_replay` with the pinned replay fixtures.

| Reference test or function | Synthetic evidence |
| --- | --- |
| `usage_counts_read_as_python_int_reads_them_in_an_answer_and_across_steers`, `a_message_mid_turn_steers_agy_with_another_prompt` | `newest_prompt_decides_in_both_orders_and_usage_is_per_turn` checks both arrival orders, duplicate replies, numeric coercion and the next warm turn. |
| `last_answer`, `tokens`, `finish` | `a_later_steer_supersedes_an_early_error_and_stop_discards_usage` checks a third prompt, output limit and interruption. `newest_rpc_error_waits_for_earlier_answers_and_exposes_only_safe_details` checks final failure and quota reset from data. |
| `open`, `usage`, `on_update` | `replayed_history_and_context_samples_do_not_bill_the_resumed_turn` checks replayed text, setup usage, context updates and cache-only prompt usage. |
| `a_turn_that_must_continue_its_conversation_stops_rather_than_start_another`, `a_conversation_agy_did_not_resume_is_given_everything_when_there_is_more` | `only_an_optional_missing_session_may_be_replaced` covers resume, load, missing capability, full prompt and exit. |
| `a_replacement_refused_before_any_work_keeps_the_saved_record`, `a_new_threads_conversation_is_kept_only_once_the_model_worked_or_the_turn_succeeded` | `work_or_success_commits_a_replacement_even_if_the_prior_id_was_lost` and the `acp-refuse-replacement` branch of `managed_selection_failure_retires_the_worker_and_preserves_the_binding`. The latter checks public and limited history, sanitized refusal and a subsequent required continuation using the original ID. |
| `signed_out_ignores_oauth_network_and_dns_errors`, `said` | `resume_never_replaces_auth_or_google_transport_failures` checks two authentication errors and an OAuth transport failure in data. |
| `a_question_is_redacted_whole_before_it_is_shortened`, `question_note`, `with_said` | `mask_complete_question_and_diagnostics_before_character_limits` checks a Unicode question, its final paragraph and diagnostic markers crossing the clipping boundary. |

## Limits and timing

The managed worker keeps its existing 30-second setup deadline. Separate slow-resume and timeout recovery schedules remain open. The adapter conservatively stops on classified quota and transport errors during resume and rejects mismatched session IDs. The reference falls back more broadly on optional resumes. The managed hub still sees the provisional ID at admission. The tests do not establish crash safety between admission and settlement.

Literal masking and common patterns cover a subset of the reference redactor. Encoded variants, arbitrary fragments split over records, parked replies crossing turns and general assistant text redaction are outside this change. The host's native session-log recovery, repeated prompts after lost answers, child-agent accounting, live provider behavior and cross-platform process checks remain unverified.

One delegated agent, no nested agents. First UTC checkpoint on 2026-12-28 was 16:21:16 during source review. The adapter changes were in place by 16:24:28 and test editing finished around 16:26:30. Documentation finished at 16:27 UTC. No local build, test, formatting or lint run. Hosted results, first compile, first working turn, model time, waits, uncached input, cache reads, cache writes, output and cost are unknown to this agent.
