# Antigravity conversations across workers

Assignment 132 compares the synthetic runner with the
[pinned Antigravity host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs).
The [selection](acp_selection.md) and [usage](agy_usage.md) notes cover
earlier behavior inside a single adapter.

## Conversation and process identity

A primary Antigravity binding keeps its conversation when the requested model
or thinking level changes. Account, subscription, workspace, harness,
principal, synthetic case and session fences still constrain the lookup.
Side continuations keep their original model and effort. The migration
looks for an exact old effort or one unambiguous known effort under the
requested model, following the same rules as Pi. An earlier model name or
an arbitrary custom effort cannot be recovered from an old digest alone.
No live home or operator session participates.

The keeper compares the actual conversation ID and the effective model and
effort before reusing a worker. Selection and that comparison share the
default and suffix handling. The worker also has to pass the existing plan,
skills and liveness checks. A mismatch retires the old process before a
fresh handshake. A new worker resumes or loads the conversation and uses
the existing ACP selection protocol. A provider must advertise an object
for additional directories to receive the skills directory.

## Recovery

An indexed missing or invalid thinking signature in the final new error
step ends the turn even if the provider returned a normal end. Only the
last step after the prompt checkpoint counts. The reader uses signed
64-bit SQLite indices, a read-only connection and at most 16 KiB of the
last payload. It accepts text and binary payloads. An unavailable checkpoint
or unreadable table supplies no evidence. As a separate compatibility
choice, the adapter also recognizes the same structured error in a deciding
prompt RPC failure. Earlier replies superseded by a steer, ordinary chat
and vague references to signatures cannot trigger this recovery.

The worker stages a failure with a replay marker and no provider ID.
The existing completion transaction applies it only after acceptance.
A required continuation then fails before prompting. The next ordinary
turn opens a new conversation with eligible history, including earlier
public bot replies. If a replacement starts work but is interrupted, its
ID can be resumed with the history still due. Completion clears that
obligation. The failed prompt is never automatically retried.

## Evidence and limits

[Integration tests](../tests/agy_sessions.rs) use temp directories, a
loopback hub and the compiled-in fake provider. The [step reader](../src/providers/acp/steps.rs)
has an additional unit test. Results are pending coordinated GitHub-hosted
verification. A targeted hosted command is
`cargo test --locked --lib --test agy_sessions --test acp_selection --test agy_usage --test first_session --test pi_effort`.

| Pinned test or function | New evidence |
| --- | --- |
| `a_new_process_resumes_the_conversation_on_any_effort`, `a_new_model_or_effort_is_never_run_in_a_process_kept_on_another` | `managed_settings_changes_resume_cold_and_broken_steps_require_new_history` checks two settings changes within a runner, a restart with another effort, return to earlier settings and warm reuse of unchanged settings. It observes admission IDs and warm flags. |
| `an_agy_that_takes_no_folders_is_sent_none` | `folder_delivery_requires_an_advertised_capability_on_every_open` checks exact open parameters for new, load and resume with null, boolean and object capability values. |
| `a_thread_whose_conversation_has_a_broken_thinking_signature_goes_on_in_a_new_one_told_everything`, `a_broken_signature_agy_logs_before_going_silent_still_lets_the_conversation_go` | The managed test runs both cases, reads the settled binding, restarts, requests an exact continuation, recovers with visible history and reuses the replacement. |
| `last_step`, `step_error`, `step_failure` | `only_a_new_final_error_can_invalidate_the_conversation` checks a large index, a stale step, near misses, a later answer and a missing table. |
| `history_told`, `resume_thread` | `a_partial_replacement_retains_history_until_a_successful_turn` covers a resumed replacement and moved history. `other_bindings_stay_isolated_and_unrelated_errors_keep_the_id` checks reservation ownership, account boundaries, an ordinary failure and a fence. |
| `last_answer`, `let_broken_go` | `signature_refusals_only_count_on_the_deciding_prompt` checks a terminal RPC refusal and one superseded by a steer. |

The two broken-session fixtures create disposable SQLite files in the
worker. A synthetic update requests a fixed error row. No raw provider
payload, prompt or arbitrary path is used to write the log. The silent
fixture starts a 200 ms wait after that update. This exercises the recovery
decision only. Native file discovery, cross-process writes, full inactivity
and tool monitoring, generic step failures, 404 continuation, exact process
reap timing and behavior on live accounts remain unverified. The runner
uses its existing admission IDs and history budget. The reference also
has a separate stable host-thread identifier.

On 2026-12-28 the first observed UTC checkpoint was 16:57:06 during source
review. The recovery and worker changes were in place by 17:00:15 and the
managed restart cases by 17:03:18. Exact start, first compile, first working
turn, elapsed model time, waits, tokens, cache breakdown and cost are
unknown to this agent. One delegated agent, no nested agents. No local
builds, tests, formatting or lint runs.
