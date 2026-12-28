# Usage windows of managed logins

Assignment 187. The reference is Tico `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`, mainly `runner-rs/src/profiles.rs`, `accounts.rs` and `fallback.rs`. One delegated agent worked from 19:23 to about 19:28 UTC on 2026-12-28 with no nested agents. Nothing here has been compiled, formatted or run. Hosted verification is pending.

## Behavior changed

- A failed turn's own reset now obeys the eight day limit. Previously only recorded windows did, so a failure naming a reset 30 days away held the login for 30 days. It now gets the 30 minute hold.
- If a failure names a reset and a recorded window is also spent, the later one applies. Previously the failure's reset always won.
- `Accounts::start_reading` begins an account and usage read on a profile's own login. `Reading::finish` keeps the account and windows together, or keeps nothing if the sign-in changed in the meantime. It needs no turn lease, so a login on hold can still be read.
- A current read that finds the login signed out drops its account, models, windows and holds. The login takes no turns until a later read finds an account or a managed sign-in replaces it. This survives a restart.
- A read with no usable answer changes nothing. It is not treated as a sign-out.

These rules are in [accounts.rs](../src/accounts.rs) and [reading.rs](../src/accounts/reading.rs). The turn lease and the new reader share the code that compares accounts and stores windows.

## Already matching

Sign-out through the configuration, window origins and the hub's support flags needed no source change. They now have tests here. [Heartbeat negotiation](../src/supervisor/heartbeat.rs) removes origins, attempt ids and model weeks that the hub does not read. `tests/heartbeat_rollback.rs` covers refusals and rollbacks of model weeks.

## Tests

All are in [tests/account_windows.rs](../tests/account_windows.rs). Pinned names are from the `profiles.rs`, `accounts.rs` and `fallback.rs` test modules. Run with `cargo test --locked --test account_windows` on a GitHub-hosted runner.

| Rewrite test | Pinned test |
| --- | --- |
| `the_latest_spent_window_within_eight_days_sets_the_hold` | `a_spent_window_gives_the_limits_reset` |
| `a_failures_own_reset_obeys_the_same_eight_day_limit` | None. The pin's local hold ignores a failure's own reset |
| `a_spent_login_returns_at_its_reset_or_after_a_turn_works` | `a_login_out_of_quota_is_ready_again_at_the_providers_reset_or_once_it_works_or_signs_out` |
| `a_spent_model_week_is_kept_beside_the_plan_week_and_holds_nothing_longer` | `a_models_own_week_is_kept_beside_the_plans_and_sent_only_to_a_server_that_reads_it` |
| `a_signed_out_read_cannot_clear_a_newer_sign_in` | `a_signed_out_read_that_started_before_a_sign_in_leaves_the_new_account` |
| `a_usage_read_started_before_a_sign_in_change_keeps_nothing` | `a_usage_read_that_started_before_a_sign_in_keeps_nothing`, `a_read_that_started_before_a_sign_out_does_not_keep_its_account` |
| `only_a_different_account_drops_the_last_ones_windows` | `another_account_on_the_same_login_drops_the_last_ones_windows` |
| `signing_out_the_computers_own_login_drops_only_its_windows` | `the_computers_own_login_keeps_its_windows_until_it_signs_out` |
| `a_windows_origin_comes_from_the_login_that_ran_and_not_the_event` | `a_window_names_whose_login_it_is_only_as_the_turn_or_the_read_did` |
| `heartbeats_send_origins_and_model_weeks_only_while_the_hub_reads_them` | `a_window_is_sent_with_its_origin_only_to_a_server_that_reads_it`, `a_models_own_week_is_kept_beside_the_plans_and_sent_only_to_a_server_that_reads_it` |

The sign-out part of the pinned quota test is checked by `signing_out_the_computers_own_login_drops_only_its_windows`. The last test runs the real supervisor against a loopback hub that changes its support flags between heartbeats.

## Differences from the pin

- The pin takes a window's origin from the event. A missing or unusable origin becomes null. This runner takes it from the lease that ran, so an event cannot claim another login and the origin is never null.
- The pin's local hold uses only recorded windows. This runner also accepts a failure's own reset, within eight days.
- In the pin, the readiness check for a signed-out login also drops a company plan's reading shown on it. Here a sign-out found by a read keeps that reading, since it belongs to the plan. A sign-out through the configuration drops it from that login's row.
- The pin's profile report clears only the account when it finds a login signed out. This runner clears the usage and holds too, because the next sign-in may be someone else's.
- A window disappears here once its reset passes. The pin keeps sending it until another reading replaces it.

## Remaining gaps

- No production code calls `start_reading` yet. A managed probe or usage refresh must start the read before asking the provider and call `finish` with the answer. Until then only turns and the managed login flow change account state.
- `heartbeat::profiles` sends windows only for a named profile known to be signed in. The pin sends its kept windows whatever the sign-in state, and the account unless the login is known to be signed out. Matching it needs changes in `src/supervisor/heartbeat.rs` and in how `src/accounts/readiness.rs` filters rows.
- Minute-long caching of profile rows has no equivalent here, so `rows_probed_while_a_sign_in_finished_are_not_kept` is unmatched.
- If the account configuration changes during a read, `finish` returns an error instead of false. Callers should treat both as not kept.
- Accounts are synthetic addresses under example.test. No provider process, credential or real usage service is involved.
- Model time, tokens and cost are unknown.
