# Native goal synchronization

This slice compares [the pinned execution path](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute.rs), [goal vocabulary](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/goals.rs) and [drive loop](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs) with the synthetic development runner. The Rust implementation is independent. The tests use temporary state, synthetic messages, loopback HTTP and fake providers.

## Decisions

The driver holds the first batch of provider inputs until the hub acknowledges the start. At that point the adapter knows the actual thread and can replace the pending request while keeping the request identifier. Claude also uses this identifier to reject late output until the new user message is echoed. A control first fetches the current goal from `GET attempts/{id}/goal`. A changed id or revision completes the control without sending provider input. A failed lookup fails the turn. Cancellation during lookup suppresses the prepared input.

For an active task whose goal matches the chat goal, Codex receives `thread/goal/set` and then `turn/start` with the task prompt. A refused set can fall back to the prompt. A managed approval or sandbox policy refusal ends the turn. Claude receives the goal command and the task prompt in one ordered batch, without a steer priority on the second frame. Pi and Antigravity retain their text prompts. A carried input inherits the original goal ownership. An explicit pause can fall back to clear on Codex and uses clear directly on Claude.

The continuity proposal holds a digest of the actual thread, goal id and revision. The provider, account and session are part of the existing binding. A confirmed completed turn and hub acceptance are normally required to reuse a new receipt. A [safe Codex drain](goal_drain.md) can preserve a confirmed running goal upon acceptance of an interrupted completion. Other interruptions can repeat a native set. The earlier `services::task_goal` helper records on issue and remains separate from this path. The reminder digest in [prompt state](prompt_parity.md) also remains separate, so a refused native set can be retried even if the ordinary reminder was delivered. The main task objective and the reminder can still overlap.

### Mid-turn control and continuation

For a running managed goal the driver reads the current revision alongside provider output. The first read is due immediately and the next is due one second after the previous read returns. A pending HTTP future survives another branch of the driver waking up. A transient read error leaves the goal unchanged. A lost lease ends the drive through the existing lease-loss path. A successful read reporting no goal, a different id or a different revision interrupts the current turn once. The attempt settles as completed for its successor, retaining only a previously accepted receipt. A local terminal judgment disables this check. A two-second deadline bounds waiting for an interrupted provider to stop.

An active Codex goal can span several provider turns. After completion the driver leaves a two-second window for an autonomous start or terminal goal notification. A fresh start keeps the owner and clears the old reply and per-turn item ids. The runner sends no extra prompt for this transition. A terminal judgment carrying a waiting line uses the current reply or note. If the window expires the runner keeps the answer and exits the drive. This local bound differs from the reference, which can wait for the overall attempt deadline.

The engine counts continuations by session binding across attempts. A human message resets the count. A fresh Codex continuation counts once and the cap is 100. A Claude judgment requesting further work counts once per record within the attempt and the cap is 30. A sentinel alone does not count. At the cap the driver emits one paused goal row and interrupts the current turn. It waits up to 30 seconds for completion, then requests Codex pause or Claude clear in the same session. A rejected Codex pause can fall back to clear. Cleanup has a separate 30-second deadline. The final reply includes a pause note with the latest nonempty reason, shortened to at most 300 characters. The driver checks for stop and lease loss before advancing these steps.

## Evidence

All tests below are in `tests/native_goals.rs`. [The original ten passed at d209234](https://github.com/ticoteam/runner-rust/actions/runs/52304313664). The expanded executable scenario and five subsequent tests await coordinated hosted verification. Run `cargo test --locked --test native_goals` on a trusted public GitHub-hosted worker through the coordinated workflow.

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
| `executable_uploads_once_and_checks_controls_after_start` | Separate runner processes share a temporary directory. The fake Codex rejects one set, accepts a task on another binding and resumes it without a second set. A stale control looks up the revision after start. The fake Claude waits for the paired task input. The expanded scenario checks two autonomous Codex turns in sequence, the final answer and a revision change during a stalled turn. |
| `codex_waits_only_for_a_fresh_start_and_keeps_the_current_answer` | Rejects a replay and a foreign thread, accepts a reused item id on the new turn, checks the current waiting line, handles an idle deadline and retains the receipt |
| `a_replaced_or_deleted_goal_interrupts_once_and_preserves_a_held_receipt` | Unchanged revision, deletion, replacement, changed revision, interrupt targeting, timeout and receipt preservation |
| `hundredth_codex_continuation_interrupts_then_pauses_only_the_original_thread` | Duplicate starts, last paragraph, exact cap, 30-second wait, late completion, pause refusal and clear |
| `claude_counts_unique_judgments_across_attempts_until_a_person_writes` | Deduplication, sentinel, separate session, human reset, bot input, count across adapters, clear after interrupt and cleanup timeout |
| `provider_output_does_not_restart_a_goal_lookup_and_lost_lease_ends_monitoring` | A blocked loopback request survives provider output. A stale lease response terminates monitoring without a duplicate request. |

## Remaining gaps

The waiting instruction is independently worded. The adapter removes its own suffix from goal notifications. Compatibility with historical suffixes, long or malformed provider records and exact golden prompt text is open. The executable test covers the fake provider protocol only. It does not establish installed-version capability detection, real provider behavior or a complete Claude transcript replay. Antigravity task fallback is untested here.

Reconciliation of an unexpected native clear with the current provider goal and transcript recovery remain open. The monitor uses a fixed read interval without event-stream recovery backoff. It can miss a revision change near a terminal event. A control after any successful lookup can still race a native request. A late autonomous start after the bounded idle window, simultaneous stop and pause, cancellation during a delayed initial lookup, pre-admission compaction on control turns and idle-session handling need dedicated schedules. The count uses the local session binding, which can split on provider or configuration changes. It does not cover an unowned goal that outlives its chat, and it does not survive process restart. The tests use a simulated clock for interrupt and cleanup deadlines. No production behavior is proposed for removal.

## Development record

One delegated agent worked on the module, tests and this comparison with the coordinator wiring existing modules. No nested delegation. The exact start time is unknown. The first recorded checkpoint was 2026-12-28 13:12:25 UTC during source review. Module and initial tests were drafted by 13:15:40 UTC. The executable and carry tests were added by 13:17:25 UTC. The binding includes the synthetic case, so the same-session refusal retry is checked at adapter level. First compile, first working turn, hosted verification, run links and finish are tracked by the coordinator. Local builds and test runs were excluded. Model time, waits, cost, token counts and cache breakdown are unknown here.

The continuation pass used one additional delegated agent with no nested delegation. Its exact start is unknown. Source review and driver coordination were in progress at 2026-12-28 13:29:54 UTC. The adapter changes were drafted by 13:31:44 UTC and the expanded synthetic schedules by 13:34:01 UTC. The coordinator integrated the driver and fake Codex changes. Local builds, tests and lint were excluded. Hosted outcomes, first compile, finish and retries are tracked centrally. Usage, cache splits, model time, waits and cost are unknown here.
