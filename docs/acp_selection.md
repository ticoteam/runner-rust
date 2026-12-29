# Antigravity selection after a resume

On 2026-12-28 the first recorded UTC checkpoint for assignment 105 was
15:45:39, during source review. Exact start time is unknown. The comparison
uses the pinned [Antigravity selection rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs#L546-L589),
[turn setup](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs#L2877-L2936)
and [restart tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs#L5005-L5143).

## Behavior

By 15:47 UTC the adapter tracked which reply it was waiting for. The
previous loop could send another model change when an effort reply reported
a different model. A new model change could mask that disagreement.

1. Only a `select` option with ID `model` counts as a model menu. If a
   successful load or resume lacks one, request the base model and require
   an actual menu in the reply. A new conversation with no menu can proceed.
2. Prefer the base model over an offered ID ending in the requested effort.
   Read grouped options from their children. Use the thinking selector from
   the latest menu, since changing models can change the effort choices.
3. During recovery, a bare acknowledgement anywhere in the sequence
   prevents prompting. The last reply must identify both current values,
   or name the legacy model ID encoding both. A different model on the
   effort reply ends selection immediately. An ordinary listed session
   keeps the pinned behavior of accepting bare acknowledgements.
4. Preserve a selection refusal as a failed turn, including the RPC method
   and any structured limit fields on the adapter event. The worker forwards
   this terminal batch through admission. A rejected selection cannot park
   the worker. The saved conversation remains available to the next turn.

## Evidence and limits

At 15:49 UTC the following synthetic checks were ready for coordinated
GitHub-hosted verification. Results are pending. A targeted hosted command
is `cargo test --locked --test acp_selection --test extra_frames --test providers --test providers_replay`
with the coordinator's pinned replay fixtures.

| Test in tests/acp_selection.rs | Observable behavior |
| --- | --- |
| `recovery_requires_provider_evidence_for_both_choices_and_stops_on_drift` | Missing options, model only, unavailable effort, wrong values and untyped selectors emit only failure and idle. A second cold handshake can recover unless the effort remains unavailable. |
| `refused_selection_preserves_failure_details_and_reopens_on_the_saved_id` | Refusal at either setting retains quota metadata. A later handshake reopens the saved conversation and sends only the new prompt. |
| `an_untyped_resume_cannot_skip_discovery_and_legacy_model_can_confirm_both` | Untyped model triggers discovery. A grouped legacy ID confirms both settings. A later warm turn sends only the prompt. |
| `a_bare_model_change_is_usable_only_when_the_resume_listed_its_choices` | A bare acknowledgement of a second model request during recovery cannot be repaired by a later complete effort reply. |
| `managed_selection_failure_retires_the_worker_and_preserves_the_binding` | A loopback hub creates a conversation, restarts the runner, then requests an ordinary and a required continuation. Persistent model refusal and missing effort confirmation each produce two cold failures with the same thread and specific reason. |

The pre-existing synthetic legacy test in `tests/providers.rs` now marks
its menu as a select. Recorded fixtures and replay expectations are unchanged.
The managed test observes admission IDs, completion text and cold-worker
timings. It does not inspect OS process IDs or prove a reap deadline.
The adapter tests simulate process exit and a later successful reply.
Changes of model or effort across persisted bindings, timeouts, native
conversation files and live provider behavior remain separate gaps.

One delegated agent handled the adapter, synthetic child cases, tests and
this note. The coordinator handled worker integration and hosted checks.
There were no nested agents or local builds, test runs or formatting runs.
First compile, elapsed model time, waits, token and cache breakdown, and
cost are unknown to this agent.
