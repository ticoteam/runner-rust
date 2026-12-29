# Pi windows and compaction reports

## Scope

Assignment 115 compared the pinned [Pi host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs)
and [compact count parser](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/mod.rs#L269-L298)
with the independent fixture adapter. On 2026-12-28 the first recorded checkpoint
was 16:11 UTC after source review. Implementation and synthetic tests reached
the coordinator at 16:14 UTC. One delegated agent worked on this assignment
and the coordinator adjusted the worker's borrow order. Exact start, separate
usage, model time and cost are unknown. No local build or test ran. Hosted
results are pending at handoff. On a trusted hosted revision the focused test
command is `cargo test --locked --test pi_compaction`.

## Decisions

`src/providers/pi/settings.rs` reads the selected Gateway model's positive
integer window and output limit. Missing or invalid values fall back independently
to 200,000 and 32,000. The requested compact point defaults to 250,000.
The reserve is the larger of 16,384 and the window minus the requested point
after raising that point to at least 100,000. A small window therefore keeps
Pi's minimum reserve. The shared parser in `src/providers.rs` preserves
Claude's handling of numeric strings, fractions and booleans.

`src/providers/routing.rs` passes the catalog through a Gateway fallback.
The final selected ID determines both the catalog row and the reserve.
`src/integrations/mcp.rs` puts the settings and catalog beside the deferred
MCP entries in a private launch directory. Only a synthetic Gateway lease
can supply the loopback endpoint. The catalog references the key variable
by name. No key value is written. OpenRouter gets empty settings in an
existing agent directory because the pin supplies no known model window.

During a prompt the host treats a nonempty result as evidence of compaction.
An automatic event carries no independent context measurement. A manual
command accepts even an empty object or the already-compacted response.
Its positive post-compaction estimate can supply context. The adapter
records observations at the terminal event, including interruption or child
exit. One adapter owns a single thread. A new turn leaves unread observations
intact. The next positive estimate replaces an earlier estimate and multiple
compactions coalesce. Context and compaction can each be read once. The
turn driver consumes both after successful completion.

## Test map

All new cases are in `tests/pi_compaction.rs`. Line references refer to
the pinned host above. Each case awaits hosted verification.

| Reference test or behavior | Rewrite case | Evidence sought |
| --- | --- | --- |
| `compact_at_is_the_windows_room_for_pi_within_its_floor_and_default` (2929) | `gateway_fallback_uses_its_own_limits_and_reserve_bounds` | Ordinary and small windows, floor, default, malformed settings, catalog transfer and substituted model |
| `a_gateway_turn_compacts_at_compact_at_and_keeps_its_retry_and_shell_settings` (2941) | `gateway_settings_and_catalog_share_the_selected_window` | Private settings, limits per model, retry, shell prefix, placeholder, loopback URL and cleanup |
| `a_gateway_model_takes_images_only_where_the_server_says_it_reads_them` (2880) | Both Gateway cases | Built-in and additional IDs, text default, optional images and excluded PDFs |
| `an_openrouter_turn_keeps_pis_compaction_until_its_model_has_a_known_window` (2988) | `openrouter_defers_to_pi_even_with_gateway_metadata` | Empty settings and retained deferred MCP entries |
| `a_compaction_with_a_result_marks_the_turn_and_one_that_failed_or_aborted_does_not` (3056) | `an_empty_or_failed_automatic_result_does_not_mark_the_thread` | Failed, aborted and empty events remain silent |
| `a_turn_that_compacts_the_session_is_recorded_for_its_thread_once` (3076) | `automatic_compaction_is_reported_once_after_the_turn_ends` | Delayed publication, repeated events, thread separation and no invented context |
| `compact_is_pis_compact_and_ends_at_its_compaction_end` (3439) | `manual_estimates_and_compaction_notices_are_consumed_independently` and existing `tests/extra_frames.rs` manual compaction case | Manual success and failure, token order, subsequent prompt and independent reads |
| Host finish (1888–1904) | `interruption_and_process_exit_preserve_a_completed_compaction` | A later interruption or exit retains completed work |

## Limits

These tests inspect temporary files and feed synthetic events directly to
the adapter. They do not demonstrate Pi triggering compaction, the host's
120-second RPC timeout, a warm Gateway relay, or a real model call. There is
no external endpoint fallback. Standalone launches without MCP or a Gateway
lease retain the empty environment required by the Python fixture and
`tests/mcp_launch.rs`. They create no agent directory. Directories have
per-launch lifetimes here. The pin also supports shared directories keyed by
contents and alternate process identities. An unread report is local to its
adapter and disappears when that adapter is dropped. Process recreation and
cross-adapter persistence remain outside this evidence.
