# Choosing a synthetic display

Assignment 164 compared how a runner picks a display number with the pinned [screen module](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/screen.rs). The source review was under way at 18:30 UTC on 2026-12-28 and the code, tests and this page were written by 18:34 UTC. The exact start, token usage and cost are unknown. Nothing was built, formatted, linted or run locally. All results await GitHub-hosted CI.

## Gap

The [managed screen fixture](screen_offer.md) always reported a working main display at `:99` and gave turns the first unused number from `:121`. It could not show another X server holding a number, an owner's override, a server that fails to start or one that exits.

## Behavior

The logic is in [displays.rs](../src/integrations/screen/displays.rs). A typed `DisplayFixture` describes the lock files, sockets and live processes of an imaginary computer. The runner reads nothing from the host and starts nothing.

- A display is held when its lock names a live process or its socket is served, by path or by abstract name. A stale lock, a leftover socket file and a lock without a positive process id leave it free.
- The main server takes the first free number from `:99` to `:120`. An override takes exactly one display, a colon and up to five digits, or reports who holds it. An invalid override and a full range have their own reasons.
- A started server counts as up only when its socket file exists and its lock names its own process. After a failure the next start waits 2, 4, 8, 16, 32 and then 60 seconds. The third failure in a row names the display in readiness.
- A running server keeps its number. When it exits, the offer, viewers and grants end. The next start chooses again.
- A turn gets the first free number from `:121` to `:199`. It shares the main display when turn displays are off, all are held or its own server fails. Readiness lists only displays of a turn's own.
- A hub session without a display name goes to the current main display, whatever its number.

The pinned source has these steps in [choose and holder](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/screen.rs), `tick_in`, `reserve_turn_display` and `acquire_turn_display_in`.

## Fixture

`integrations.screen_fixture` in a temporary synthetic configuration accepts `true` for the default computer or an object with these optional fields. Any other value, an unknown field or a wrong type leaves the screen out of the heartbeat.

| Field | Meaning |
| --- | --- |
| `display` | Stands for `TICO_SCREEN_DISPLAY`. The real variable is never read. |
| `turn_displays` | Stands for `TICO_TURN_DISPLAYS`. `0`, `false`, `off` and `no` turn it off. |
| `displays` | Number to `{"lock": text, "socket": state}`. States are `absent`, `stale`, `served`, `abstract` and `unverified`. The last is a file on a system that cannot list who serves it. |
| `processes` | Live process id to name, or null when the name is unreadable. |
| `main_start`, `turn_start` | `"ready"`, or `{"observed": {"pid": id, "claim": {...}}}` for the state our server leaves after starting. |
| `server_run` | A changed number means the running main server exited. |

## Shared hooks

The supervisor passes each fresh fixture to the display manager. The relay handles missing displays even when the provider has already been granted screen access.

| File | Hook |
| --- | --- |
| [integrations.rs](../src/integrations.rs) | Export `DisplayClaim`, `DisplayFixture`, `DisplayHolder`, `DisplaySocket` and `ServerStart` from `screen`. |
| [supervisor.rs](../src/supervisor.rs) | Read the setting with `DisplayFixture::from_setting`. Pass the result, or the default, to `screen_displays` before `managed_screen`, whose fixture flag becomes whether a fixture was read. |
| [relay.rs](../src/integrations/relay.rs) | Treat the `NoDisplay` error from `reserve_display` as a turn without a display. Refuse `/screen` for such a turn instead of unwrapping. |

Without the relay hook, a managed turn that asks for a screen fails while the main display is unavailable. The pin runs that turn without `DISPLAY`.

## Evidence map

Typed and supervisor tests are in [screen_displays.rs](../tests/screen_displays.rs). Unit tests are in [displays.rs](../src/integrations/screen/displays.rs) and [managed_tests.rs](../src/integrations/screen/managed_tests.rs). All pinned names are in screen.rs. The managed unit tests run only on Linux. None has run yet.

| Rewrite test | Pinned test | Scope |
| --- | --- | --- |
| `an_override_must_be_a_colon_and_up_to_five_digits` | `the_display_override_is_a_colon_and_a_number` | Same accepted and refused forms, plus a signed number. |
| `live_locks_and_served_sockets_are_passed_over` | `a_display_another_x_server_holds_is_passed_over` | Adds abstract and unverified sockets. |
| `stale_or_unreadable_claims_leave_a_display_free` | `a_stale_lock_and_socket_leave_the_display_free` | Adds negative, oversized and unreadable process ids. |
| `an_override_never_searches_and_names_the_holder` | `the_override_is_used_exactly_and_says_who_holds_it` | Selection and exact text. |
| `a_holder_is_described_only_as_far_as_it_is_known` | `the_reason_names_the_holder_only_when_it_can` | Exact text and the 200 character limit. |
| `a_full_range_says_so_and_an_override_can_leave_it` | `every_display_in_use_says_so` | Exact text. |
| `a_display_is_ours_only_when_its_lock_names_our_server` | `a_display_is_ours_only_when_its_lock_names_our_xvfb` | Ownership check. |
| `turn_displays_are_on_unless_the_setting_says_off` | `turn_display_flag_and_session_display_parsing_behave_safely` | The flag half. Session names are covered by the managed cases. |
| `only_true_or_a_well_formed_object_describes_a_computer` | None. Fixture parsing. | Fails closed. |
| `managed_offer_follows_the_chosen_display` | `the_override_is_used_exactly_and_says_who_holds_it`, `the_capability_is_offered_only_when_on_and_usable` | Supervisor and loopback hub: reason, withdrawn capability, stream closure and return. |
| `a_silent_server_backs_off_then_names_its_display` | `an_xvfb_that_does_not_serve_its_own_display_is_never_taken_as_up` | The silent half, without a process. Adds waits and the third failure. |
| `a_display_taken_during_our_start_is_passed_over` | `an_xvfb_that_does_not_serve_its_own_display_is_never_taken_as_up` | The foreign half, without a process. |
| `a_running_server_keeps_its_display_until_it_exits` | None. Follows the pinned `tick_in` and `Proc::running`. | Reselection and backoff reset. |
| `turns_skip_held_numbers_and_share_the_main_display_as_a_last_resort` | `concurrent_turns_receive_distinct_displays_and_clean_up_on_drop` | Distinct numbers, reuse and every fallback. No servers or directories. |
| `an_override_inside_the_turn_range_never_doubles_up` | None. Follows the pinned `choose` and `reserve_turn_display`. | Main, shared and turn numbers cannot collide. |
| `a_lost_main_server_drops_its_grants_and_comes_back_elsewhere` | `live_the_screen_takes_the_next_free_display_or_the_override` | The next free number only. The pinned case is ignored by default and uses real programs. |
| `turns_skip_held_displays_and_then_share_the_main_one` | `readiness_includes_active_turn_displays_only_when_hub_supports_them`, `concurrent_turns_receive_distinct_displays_and_clean_up_on_drop` | Relay leases and readiness names. The [existing unit test](../src/integrations/screen.rs) covers the missing hub feature. |
| `a_turn_runs_without_a_display_while_the_main_one_is_unavailable` | None. Follows the pinned `display` and `acquire_turn_display`. | Exercises the relay hook. |

## Limitations

- No real lock, socket table, process, Xvfb, window manager or x11vnc is read or started. Real parsing of `/proc`, permissions, start deadlines and process cleanup remain unproved.
- The fixture is checked on supervisor passes. The pin checks every five seconds, so a retry can come later here.
- The pin keeps the last VNC state when Xvfb exits and can briefly report the screen as available. Here the offer ends on the pass that sees the exit.
- The pin sends a session with a malformed display name to the main display. Here that row is ignored.
- An override above `:65535` works for the main display, but turns cannot share it.
- Missing programs, the cloud default and the choice between control and view endpoints are outside this assignment. Managed viewers stay read-only.
- This module does not use SQLite, so the checked integer conversion rule does not arise.
