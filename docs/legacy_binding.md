# Importing synthetic provider bindings

The pinned [conversation rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/conversation.rs#L10-L118) and [turn lookup](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L473-L541) still consult the [shared session tables](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/state.rs#L552-L686). A synthetic turn reaches the new reader through `Plan::open` after account selection and checkout placement.

The reader opens the temporary store's shared `runner.sqlite` read-only and takes one SQLite snapshot. It uses the exact bot, runtime and room key first. An unbound native root can also look up its earlier conversation key if neither key has a nonzero computer fence. Shared public chat never adopts the bot's private history. Each imported thread brings its message cursor and interrupted, fallback and refusal flags. The first prompt rebuilds standing instructions.

The rewrite's binding includes more information than the old row. A digest in `continuity.sqlite` records the first lookup per shared key and runtime, including misses. The reservation transaction also installs the imported binding and preserves an existing local slot. A Clear or computer move closes discovery across providers for that key and its earlier alias. Shared rows stay available to the synthetic peer. A rejected provider proposal leaves the imported baseline subject to the usual interruption warning.

## Evidence

The following cases in [legacy_binding.rs](../tests/legacy_binding.rs) use disposable SQLite fixtures and synthetic identifiers. All seven passed at [7d84b67](https://github.com/ticoteam/runner-rust/actions/runs/52315989421).

| Test | Property |
| --- | --- |
| `native_root_adopts_cursor_and_warnings_once_without_editing_shared_rows` | Resume a pre-native thread, bound the prompt by its cursor, keep warnings, settle a replacement and isolate another model and audience. |
| `exact_keys_win_and_shared_public_does_not_inherit_bot` | Prefer a native row and separate a shared chat, bot session and private task with a parent task key. |
| `matching_epoch_resumes_but_clear_closes_every_runtime_even_on_lease_loss` | Resume at a known epoch, ignore late settlement and prevent another provider from rediscovering a cleared row. |
| `counterless_claim_keeps_shared_epoch_and_moved_epoch_rejects_exact_resume` | Retain a prior epoch when the claim omits it and reject an exact continuation after a reset. |
| `older_key_cannot_cross_a_computer_fence_and_exact_key_must_match_it` | Check matching and changed computer fences for current and older keys. |
| `refusal_and_invalid_ids_never_reach_provider_or_exact_continuations` | Reject a refused exact continuation, retain the replacement reason and ignore malformed thread IDs. |
| `isolated_and_disposable_turns_leave_unbound_history_alone` | Isolate principals, worktrees, forks, fresh turns, subscriptions, named profiles and fallback attempts. |

## Limits and timing

This is a one-way handoff for a quiescent synthetic session snapshot. Concurrent peer changes after discovery, writes back to the shared tables and old JSON caches remain unsupported. The reader skips personal or owner-bound scopes, custom harnesses, profile and subscription suffixes, checkout-specific keys, side and source bindings, and identifiers outside the runner's accepted syntax. Prompt digests and provider context estimates are not transferred. The old key cannot prove which model or lane created the thread. The first eligible primary slot takes it. Empty or mismatched records can still cause a cold start. End-to-end provider confirmation after import, crash injection and mixed-version writers need separate evidence.

One additional agent worked on assignment 70 on 2026-12-28 from approximately 14:23 to 14:28 UTC. Reading the pinned lookup and state contracts informed the import decision. No local compilation, tests, lint, formatting, deployment or nested delegation took place. Hosted results and retries belong in the coordinated run log. Model time, wait time, cache reads and writes, uncached input, output and cost are unknown.
