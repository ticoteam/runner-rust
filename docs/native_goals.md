# Native goal synchronization

This slice compares [the pinned execution path](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute.rs), [goal vocabulary](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/goals.rs) and [drive loop](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs) with the synthetic development runner. The Rust implementation is independent. The tests use temporary state, synthetic messages, loopback HTTP and fake providers.

## Decisions

The driver holds the first batch of provider inputs until the hub acknowledges the start. At that point the adapter knows the actual thread and can replace the pending request while keeping the request identifier. Claude also uses this identifier to reject late output until the new user message is echoed. A control first fetches the current goal from `GET attempts/{id}/goal`. A changed id or revision completes the control without sending provider input. A failed lookup fails the turn. Cancellation during lookup suppresses the prepared input.

For an active task whose goal matches the chat goal, Codex receives `thread/goal/set` and then `turn/start` with the task prompt. A refused set can fall back to the prompt. A managed approval or sandbox policy refusal ends the turn. Claude receives the goal command and the task prompt in one ordered batch, without a steer priority on the second frame. Pi and Antigravity retain their text prompts. A carried input inherits the original goal ownership. An explicit pause can fall back to clear on Codex and uses clear directly on Claude.

The continuity proposal holds a digest of the actual thread, goal id and revision. The provider, account and session are part of the existing binding. A confirmed completed turn and hub acceptance are required to reuse a new receipt. This is more conservative than recording the revision on provider start. An interrupted attempt can repeat a native set. The earlier `services::task_goal` helper records on issue and remains separate from this path. The reminder digest in [prompt state](prompt_parity.md) also remains separate, so a refused native set can be retried even if the ordinary reminder was delivered. The main task objective and the reminder can still overlap.

## Evidence

All tests below are in `tests/native_goals.rs`. [All ten passed at d209234](https://github.com/ticoteam/runner-rust/actions/runs/52304313664). Run `cargo test --locked --test native_goals` on a trusted public GitHub-hosted worker through the coordinated workflow.

| Test | Contract and observations checked |
| --- | --- |
| `receipt_needs_both_the_native_turn_and_hub_acceptance` | Start order, unchanged task input, lease rejection, accepted retry, carry, repeated loads, revised goal and replacement thread |
| `refused_task_set_keeps_the_prompt_but_never_retries_policy_failure` | Unsupported Codex request, duplicate response, retry on the same session and managed refusal |
| `late_goal_responses_cannot_start_work_after_interrupt` | A late success cannot send a task prompt and a late pause refusal cannot trigger clear |
| `stale_and_unreadable_controls_write_nothing` | Different goal, different revision, malformed action and failed lookup yield no writes |
| `controls_use_revision_checked_input_and_pause_can_clear` | Codex pause refusal, clear completion, resume and Claude pause |
| `claude_carries_prompt_and_scopes_judgments_to_the_main_turn` | Paired frames, separate UUIDs, ignored child, duplicate judge record, ownership, removal of internal fields and waiting line |
| `codex_distinguishes_waiting_limits_and_clear` | Wrong thread, unknown state, complete, blocked, usage and budget limits, waiting, clear |
| `only_supported_matching_active_tasks_start_natively` | Pi, paused goal, unrelated task and command preserve the original batch |
| `objective_suffix_fits_by_character_count` | The additional waiting instruction fits at exactly 4,000 Unicode scalar values and is omitted above that threshold |
| `executable_uploads_once_and_checks_controls_after_start` | Separate runner processes share a temporary directory. The fake Codex rejects one set, accepts a task on another binding and resumes it without a second set. A stale control looks up the revision after start. The fake Claude waits for the paired task input. Hub checks include uploaded goal payloads, sequence, final text and completion. |

## Remaining gaps

The waiting instruction is independently worded. The adapter removes its own suffix from goal notifications. Compatibility with historical suffixes, long or malformed provider records and exact golden prompt text is open. The executable test covers the fake provider protocol only. It does not establish installed-version capability detection, real provider behavior or a complete Claude transcript replay. Antigravity task fallback is untested here.

This slice does not implement an autonomous Codex continuation loop, reconciliation of an unexpected native clear with the current provider goal, in-flight revision polling, transcript recovery, continuation counters across turns, the 30 and 100 try pause limits, or their interrupt and clear deadlines. An external control after the lookup can still race a native request. Cancellation during a delayed lookup, pre-admission compaction on control turns and idle-session goal handling need dedicated schedules. No production behavior is proposed for removal.

## Development record

One delegated agent worked on the module, tests and this comparison with the coordinator wiring existing modules. No nested delegation. The exact start time is unknown. The first recorded checkpoint was 2026-12-28 13:12:25 UTC during source review. Module and initial tests were drafted by 13:15:40 UTC. The executable and carry tests were added by 13:17:25 UTC. The binding includes the synthetic case, so the same-session refusal retry is checked at adapter level. First compile, first working turn, hosted verification, run links and finish are tracked by the coordinator. Local builds and test runs were excluded. Model time, waits, cost, token counts and cache breakdown are unknown here.
