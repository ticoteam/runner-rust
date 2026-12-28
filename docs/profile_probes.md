# Fresh account reads for managed profiles

Assignment 192. The reference is Tico `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`, mainly `read_codex` and `Refreshes::poll` in `runner-rs/src/subscription_refresh.rs`, with `accounts.rs` and `profiles.rs`. This puts `Accounts::start_reading` from [usage windows](account_windows.md) to use in the running supervisor. Nothing here has been compiled, formatted or run. Hosted verification is pending.

## Behavior

A usage refresh for an isolated Codex profile can now ask for a new account and usage read. The hub adds `"synthetic_read": true` to the work item.

```json
{"refreshes":[{"id":"r1","profile":"lab","runtime":"codex","synthetic_read":true}]}
```

1. The runner notes the profile's current login with `start_reading`.
2. It posts `{"synthetic":true,"profile":"lab","runtime":"codex"}` to `runner-synthetic-account-reads` on the loopback hub, which stands in for the provider.
3. The hub answers with `{"synthetic":true,"status":{},"limits":[]}`. `status` has the shape of a Codex account read and `limits` holds `rate_limits` events.
4. The runner keeps the answer only if the login is still the one it noted. The report uses that same decision.

| Answer | Report | Stored state |
| --- | --- | --- |
| Current account with one valid weekly window | `succeeded` with that week | Account and windows kept |
| Current account without exactly one weekly window | `unavailable` | Account and any usable windows kept |
| Current account with an unusable weekly window | `failed` | Account kept. A window that the shared checks refuse leaves the earlier one |
| Current and signed out | `failed` | Account, windows and holds dropped |
| A sign-in or sign-out ran since the read began | `failed` | Unchanged |
| No answer, an unmarked answer or no recognizable account | `failed` | Unchanged |

Work without the flag behaves as before and reports the week that turns recorded. Shared profiles, the computer's own login, other runtimes and subscriptions are reported as `unavailable` without a read.

### Sign-ins that are saved but not yet loaded

The login queue saves the registration, reports `signed_in` and only then lets the supervisor reopen its accounts. An answer arriving in between used to pass the freshness check, because the open accounts did not know about the new sign-in. `Reading::finish` now also compares the registration on disk with the one the accounts were opened from. If they differ it returns an error and changes nothing. During a half-written edit the last good registration still applies.

## Supervisor hooks

No change to `src/supervisor.rs` is needed. These existing calls carry the feature.

| Place | Existing call | Role |
| --- | --- | --- |
| `Supervisor::maintain`, login step | `self.logins.poll(&loaded.config, hub)` | Saves the sign-in |
| `Supervisor::maintain`, account step | `self.engine.accounts = Accounts::open(&local)?` | Replaces the accounts. Reads begun on the old ones are refused |
| `Supervisor::maintain`, last step | `self.refreshes.spawn(...)` around `accounts.poll_refreshes(&hub, true)` | Runs the read in the background, one at a time. Heartbeats and sign-ins continue |
| `Supervisor` event loop | `self.refreshes.join_next()` | Allows the next refresh |

A probe added elsewhere must call `start_reading` before it asks the provider and `finish` with the answer. It must treat both `Ok(false)` and an error as not kept.

## Tests

All are in [tests/profile_probes.rs](../tests/profile_probes.rs). Pinned names are from the test module of the file shown. Run with `cargo test --locked --test profile_probes` on a GitHub-hosted runner.

| Rewrite test | Pinned test |
| --- | --- |
| `a_managed_read_answered_before_the_accounts_reopen_is_not_kept` | `a_usage_read_that_started_before_a_sign_in_keeps_nothing` (`accounts.rs`) |
| `a_managed_read_answered_after_the_accounts_reopen_is_not_kept` | `a_usage_read_that_started_before_a_sign_in_keeps_nothing` (`accounts.rs`), `rows_probed_while_a_sign_in_finished_are_not_kept` (`profiles.rs`), only that the next read asks again |
| `a_managed_signed_out_answer_leaves_the_newer_sign_in` | `a_signed_out_read_that_started_before_a_sign_in_leaves_the_new_account` (`accounts.rs`) |
| `a_saved_sign_in_refuses_an_older_read_before_the_accounts_reopen` | No single pinned test. The pin has no separate reopen step |
| `a_refresh_reports_only_the_week_its_own_read_found` | `weekly_window_is_read_and_checked` (`subscription_refresh.rs`), report states only |

The three managed tests run `supervisor::run` against a loopback hub on an ephemeral port. The hub holds the first answer while a queued sign-in replaces the login, releases it, then answers a second read with the new account. They check the requests, both reports, every heartbeat and the stored state. Old data must not appear in any of them.

The fourth test only parses a URL with the unprivileged port 11001 and opens no socket. The tests read no SQLite rows, so no integer conversion applies.

## Differences and limits

- The pin starts `codex app-server` and speaks its protocol. Here one loopback request replaces it. Process start, the bot user, protocol errors and slow exits are not covered.
- The pin keeps and reports usage even if the account part of a read fails. Here an answer needs a recognizable account.
- The pin's profile report runs its own sign-in probes, caches rows for a minute and repeats account reads every ten minutes. None of those exist here, and `a_failed_read_waits_its_turn` is unmatched. Reads happen only when the hub asks.
- The pin refuses a read only for a change to that login. Here any change to the account configuration, profiles or default profile during a read refuses it. The hub can ask again.
- A read waits at most ten seconds for the hub. Until it ends, no other usage refresh starts and a pending subscription revision waits for the next poll.
- A sign-in saved after the check but before the report arrives can still be followed by a report about the old login. No stored state is affected.
- A queued sign-in applies only to the default profile, so the managed tests use an isolated default.
- In the first managed test the hub holds the `signed_in` report for up to 1.5 seconds so that the old answer is handled before the accounts reopen. On a very slow worker the answer could arrive after that. The test would still pass, and the fourth test covers that window without timing.

## Work record

One delegated contributor worked on 2026-12-28 with no nested agents. The first recorded time was 19:38:22 UTC, after the first source reads. Code and tests were drafted by 19:42:18 UTC and this document followed. No builds, tests, formatting or hosted jobs were run by the contributor. Model time, tokens, cost, first compile and hosted outcome are unknown.
