# Fallback parity

Assignment 148. The reference is Tico `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`, `runner-rs/src/fallback.rs`, with its caller in `runner-rs/src/execute/turn.rs`. The pin was read on 2026-12-28. The implementation and tests were drafted by 17:45 UTC that day. Nothing here has been compiled, formatted or run. Hosted verification is pending.

[Provider selection](../src/providers/routing.rs) computes the whole ordered list before a turn. The pin chooses one hop at a time. The rules below are independent of that difference.

## Rules changed

- A named fallback is the whole policy. If it is refused, incomplete or unknown, the turn does not move to a company provider. Previously it did.
- A named fallback on the primary's own shared login is ignored, so company providers can run. Pi uses a key per bot and keeps its named fallback.
- A delivered subscription overrides a refused or unready login.
- The company's blocked list, gateway pick and turn effort apply to company routes. A named route keeps its own model, effort and compaction window. Blank effort falls through to the next source.
- A company route never returns to the primary's runtime. This now covers a gateway primary with a Pi row. The gateway is a separate place and can follow a Pi primary.
- An ordinary Pi company row needs the bot's key, even when Pi reports ready. A gateway row needs only the turn's relay.
- Reply style and verbosity follow the turn to its fallback. Session IDs and `compact_first` do not.
- A past quota reset uses the 30 minute hold. An empty login name is the computer's own login. Pi keys are never held.
- Replayed references use spaced JSON, empty references are dropped, and committed batches are labelled. The private Assistant room is still identified by its configured name.

## Tests

All are in [tests/fallback_parity.rs](../tests/fallback_parity.rs). Pinned names are from the `fallback.rs` test module unless marked.

| Test | Pinned tests | Not covered |
| --- | --- | --- |
| `a_refused_named_login_ends_the_chain_unless_a_subscription_covers_it` | `a_configured_fallback_its_runtime_refused_for_this_bot_is_not_taken`, `a_configured_fallback_a_delivered_subscription_covers_is_taken_despite_the_refusal` | Per-bot refusal storage. The claim supplies the flags |
| `an_incomplete_or_unknown_named_route_never_becomes_a_company_route` | `the_fallback_needs_a_harness_and_a_model`, `the_default_keeps_an_explicit_fallback_honours_off_and_skips_the_primary` | Diagnostic and prompt wording |
| `named_effort_wins_and_company_routes_keep_the_turns_effort` | `the_fallback_needs_a_harness_and_a_model`, `the_default_keeps_an_explicit_fallback_honours_off_and_skips_the_primary` | |
| `compaction_window_belongs_to_the_named_route_only` | `a_named_fallback_compacts_at_its_own_window_and_any_other_hop_at_the_turns` | Provider compaction itself |
| `a_named_model_on_the_spent_login_yields_to_other_company_providers` | `a_named_model_on_the_limited_primary_login_does_not_hide_the_next_company_provider` | Profile variants |
| `company_routes_follow_row_order_and_skip_mismatched_blocked_or_unready_rows` | `a_company_row_whose_harness_runs_on_another_runtime_is_skipped_for_the_next`, `the_default_keeps_an_explicit_fallback_honours_off_and_skips_the_primary` | |
| `pi_needs_its_bot_key_and_the_gateway_needs_only_the_relay` | `a_key_only_provider_is_skipped_unless_the_turn_carries_its_key`, `the_gateway_row_runs_only_with_the_turn_relay_and_last` | Real keys and relays. Flags stand in for both |
| `the_gateway_pick_replaces_only_a_company_gateway_model` | `the_gateway_hop_runs_the_bots_own_pick_when_the_server_sent_one` | |
| `a_pi_primary_can_end_on_the_gateway_and_a_gateway_primary_never_returns_to_pi` | `a_pi_bot_on_its_own_key_can_end_on_the_gateway_and_a_gateway_bot_never_hops_to_itself`, `a_gateway_hop_that_hit_its_cap_is_not_chosen_again_for_the_turn` | A gateway cap in a live turn |
| `a_route_keeps_reply_settings_but_no_session_from_the_primary` | None. Checked against the hop settings in `execute/turn.rs` | |
| `holds_separate_logins_and_end_at_a_future_reset_window_or_success` | `a_login_out_of_quota_with_no_reset_is_skipped_for_the_next_fallback_row_until_the_window_passes`, `a_login_out_of_quota_is_ready_again_at_the_providers_reset_or_once_it_works_or_signs_out`, `a_bots_own_key_is_never_kept_as_a_login_another_bot_shares` | Hold and selection together. `a_profile_on_the_operators_logins_shares_its_quota_and_an_isolated_profile_keeps_its_own` needs profile mapping |
| `replay_keeps_the_newest_contiguous_visible_messages_in_order` | `a_fallback_replays_the_newest_messages_that_fit_oldest_first_with_its_own_replies`, `a_first_turn_pack_is_the_conversations_own_and_leaves_out_what_its_readers_may_not_read` | Separate lead text and `moved_history` |
| `a_private_assistant_room_is_withheld_under_its_configured_name_only` | The Assistant checks in the same two tests | The pin recognizes only the name `assistant` |
| `managed_limits_try_each_company_provider_once_in_order` | `a_hop_that_hits_its_limit_too_moves_on_to_the_next_row_it_has_not_tried`, `a_turn_whose_every_hop_hits_its_limit_tries_each_place_once_and_ends` | Token use before a limit |
| `managed_named_routes_honor_refusal_subscription_and_the_spent_login` | The refusal, subscription and spent-login tests above | Real sign-in or subscription delivery |

The managed tests start the development runner, a loopback hub and synthetic children. The claim supplies the company rows and readiness flags. They check the final harness, outcome, limit flags and number of moves. They do not observe the selected model or compaction setting inside a child.

## Deliberate differences

- Gateway rows sort last. The pin uses row order and relies on the server to put the gateway last.
- A cut replay message stays inside the budget. The pin can exceed it by two characters.
- Replay has one lead sentence for every use. The pin has three.
- A named route may give `runtime` instead of `harness`, as older synthetic claims here do.
- `ready: false` also stops a named route. The pin checks only refusal and lets the start fail.

## Managed selection

The supervisor caches company model rows and login holds from the shared config read. It accepts only the route names and model, never launch settings. The account registry projects login status, per-bot Pi availability, future holds and synthetic subscription metadata. Admission still checks the actual lease and revision. `the_hub_catalog_skips_only_the_held_login` compares two real processes with different hold owners. Existing gateway override cases now exercise company rows. Explicit synthetic fixture flags remain supported. A granted gateway also starts on the matching fallback. Account persistence handles local limits separately from the isolated `Cooldowns` exercise.

## Remaining differences

4. After a spawn or sign-in failure, the turn loop can take any remaining route. The pin allows only the named one, including one on the primary's runtime.
5. The turn loop sets `primary_limited` for every fallback after a limit. The pin sets it only for a company route.
6. `src/turn/held.rs` names a refused or spent-login fallback in its unavailable message. The pin reports that no fallback is ready.
7. The turn loop writes a generic move diagnostic. The pin names both harnesses and the reason.
8. A fallback receives no `tools` or `managed_mcp` settings. The pin grants MCP servers to the fallback harness.
9. `src/continuity.rs` replaces `history` with `moved_history`, and replay then stops at the current message. The pin includes later messages from `moved_history` and skips only the current one.

The change reads and writes no SQLite data. Worker token use, cache use and cost are unknown.
