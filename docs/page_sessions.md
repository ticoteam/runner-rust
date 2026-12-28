# Page sessions and Clear counters

On 2026-12-28 at approximately 18:04 UTC, one delegated agent compared the [session planner](../src/continuity.rs) with the pinned [session key and Clear source](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/conversation.rs), [per-session counters](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/state.rs#L601-L650) and [tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L118-L148). The planner changes and tests were written by 18:07 UTC.

## What was wrong

Page turns already started a new provider thread and saved none. Two differences from the pinned runner remained, both found by reading the code:

1. **A page shared its chat's room.** The planner compared the page's Clear counter and computer fence with the chat's before discarding the page. A late page claim with an old counter could delete the chat's saved thread or a running chat's reservation. A page with a newer counter used up the Clear, so the next chat turn no longer knew about it.
2. **Each room had one Clear counter.** The pinned runner records a counter for each conversation using a session. A bot thread or task can serve several conversations. With one counter, alternating between conversations at different values looked like a Clear every time.

## Decisions

- The attempt ID identifies a page's session, even when the claim names a private chat or task. The planner never reads or writes chat counters, fences, bindings or old shared threads for a page. A page also cannot select a task's fallback session.
- A new `room_epochs` table stores one counter per room and source. The bot and public threads use `bot_session_epoch` under an empty source. Other sessions use `session_epoch` under the thread root, or the conversation if there is no root. A bot thread uses that same rule when an older hub omits the bot counter.
- A counter without a conversation ID is ignored, as in the pinned runner. The empty source belongs to the bot counter.
- The existing `rooms` value stays in place for older stores and the [shared import](legacy_binding.md). The first source seen after an upgrade inherits it. No existing row is rewritten.
- Fork, exact continuation, source continuation and replacement code is unchanged. Prompt and history rendering is unchanged.

## Test mapping

All seven tests are in [tests/page_sessions.rs](../tests/page_sessions.rs). They were **unverified** at handoff. No build, test, lint or format command was run. The targeted hosted command is `cargo test --locked --test page_sessions`.

| Rewrite test | Pinned tests |
| --- | --- |
| `managed_pages_start_alone_and_leave_the_private_chat_resumable` | `execute/tests.rs`: `make_page_uses_its_own_provider_session` |
| `managed_page_epochs_cannot_apply_or_undo_a_chat_clear` | `execute/tests.rs`: `make_page_uses_its_own_provider_session`, `a_chat_clear_resets_its_root_session_and_its_sub_threads_and_not_the_bots_shared_thread` (root Clear only) |
| `managed_bot_and_conversation_threads_follow_their_own_epochs` | `execute/tests.rs`: `the_shared_bot_thread_moves_with_the_bots_epoch_and_any_other_with_its_conversations` |
| `managed_older_hub_counters_are_compared_per_conversation` | `execute/tests.rs`: `the_shared_bot_thread_moves_with_the_bots_epoch_and_any_other_with_its_conversations` (missing counters) |
| `a_page_cannot_revoke_a_running_chat_or_continue_its_thread` | `execute/tests.rs`: `make_page_uses_its_own_provider_session` |
| `a_task_ignores_counters_from_other_rooms_and_a_clear_drops_its_side_thread` | `execute/tests.rs`: `the_shared_bot_thread_moves_with_the_bots_epoch_and_any_other_with_its_conversations` (task case)<br>`state.rs`: `a_session_clear_and_computer_fence_drop_only_affected_threads` (Clear and side thread only) |
| `an_older_store_keeps_its_counter_until_that_source_moves` | No direct pin. Checks the rewrite's own schema change. |

The four `managed_` tests run each claim in a separate `tico-runner run --once` process against a loopback hub, with one temporary store per scenario. They check the Codex open request (`thread/start` or `thread/resume`), the thread ID sent when the turn starts, the reported session, the reply and completion. The page and bot tests also check the saved bindings. The other three tests call the planner directly to control overlap, side sessions and the older schema. Count queries read SQLite integers as `i64` and use checked conversions in both directions.

## Limits

- The managed cases use only the built-in synthetic Codex child. They do not cover other providers, a page fallback, page publication or a real provider transcript.
- Relationship runs still observe counters in their underlying room. The pinned runner gives each run its own key, so the first problem above can still occur there.
- When a room is first seen with a nonzero counter and no saved thread, the planner still reports a Clear, which suppresses history replay. The pinned runner reports one only if it dropped a thread. This was left alone because it changes prompt history.
- Private rooms without a thread root keep their own conversation session. The pinned key can place them in the shared bot thread. This existing separation is intentional.
- The shared import still compares against the last counter seen in a room, whichever conversation sent it. A mismatch causes a cold start.
- If several conversations used a room before the upgrade, the inherited counter may have come from a different one. That can cause one extra cold start, or miss one Clear made before the upgrade if the values happen to match.

No shared hook is required. The coordinator can add the pairs above to the coverage map. Model time, waits, cache use, tokens and cost are unknown.
