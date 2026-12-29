# Heartbeats after a server rollback

Assignment 153. The reference is Tico `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`, `runner-rs/src/runner.rs`, with the refusal rules it calls in `lanes.rs` and `readiness_extra.rs`. One delegated agent read the pin and wrote this from 17:54 to about 18:00 UTC on 2026-12-28. Nothing here has been compiled, formatted or run. Hosted verification is pending.

The [negotiation policy](../src/supervisor/heartbeat.rs) decides what to leave out after a 422. The [managed tests](../tests/heartbeat_rollback.rs) run the public supervisor against a loopback hub.

## Behavior changed

- A floor server names a refused browser report `body.readiness.StructuredReadiness.browser`. The policy did not recognise that form, so the heartbeat failed. It now drops the named field for ten minutes. This applies to every optional readiness field.
- Errors under `body.readiness.dict[...]` describe the server's older map of booleans. As before, they never select a field.
- An "extra" error inside an optional readiness field now drops that field, as the pin does. Other errors inside one still do not.
- A refused usage window on the computer's own login drops both of its windows for ten minutes. A refused key drops only the key. Previously a usage refusal could also remove the account, and a key refusal removed account data and then failed.
- A refused model week is removed from the computer's own login and every profile in one post. It returns when an answer advertises `subscription_usage_models` again. Previously a refusal naming a profile used a ten minute hold and left the own login's copy for another post.

## Order for mixed refusals

Each post gives up one kind of field. All capabilities refused by position go together.

1. Capabilities named by position
2. A profile's plan week, then worktree stamps
3. The newest capability, when the whole list was refused
4. Root fields and other profile fields
5. Capacity above 32, for this heartbeat only
6. Model weeks
7. Own login usage, then its key
8. Other optional readiness fields
9. Credential source, then accounts

Steps 1 to 5 keep their existing order. Model weeks moved ahead of readiness fields to match the pin. Holds still last ten minutes. Model weeks, credential source and accounts follow the server's answer instead of a timer.

## Tests

Pinned names are from the `runner.rs` test module unless marked. The first six are managed tests. The last three are unit tests in the policy's module.

| Rewrite test | Pinned test |
| --- | --- |
| `a_rolled_back_hub_loses_only_model_weeks_until_it_reads_them_again` | `a_server_rolled_back_loses_only_each_models_own_week` |
| `account_windows_wait_for_support_and_leave_after_a_rollback` | `accounts_stay_here_until_the_server_takes_them`, windows only |
| `a_floor_hub_loses_only_plan_usage_and_the_browser_report` | `a_new_runner_checks_in_with_a_floor_hub_that_refuses_plan_usage_and_the_browser_report` |
| `own_login_refusals_hold_usage_and_key_apart` | `an_older_server_loses_only_the_own_logins_usage_windows` and `an_older_server_loses_only_the_own_logins_key_source` (`readiness_extra.rs`) |
| `mixed_refusals_give_up_one_kind_per_post` | No single pinned test. Follows the order of checks in `post_heartbeat` |
| `floor_refusals_are_retried_only_after_ten_minutes` | No single pinned test. Follows `DROP_FOR` in `lanes.rs` |
| `a_model_week_refusal_spares_both_plan_weeks_and_waits_for_support` | `a_server_rolled_back_loses_only_each_models_own_week` |
| `an_unlocated_refusal_takes_accounts_but_not_a_named_plan_week` | `accounts_stay_here_until_the_server_takes_them` |
| `structured_readiness_holds_are_narrow_and_expire` | The floor browser test above and the two `readiness_extra.rs` tests above |

The managed tests seed usage windows through the account registry in a temporary directory, then compare whole request bodies where a refused post is retried. The expiry test uses a paused clock. They run no provider and read no SQLite rows, so no integer conversion applies.

## Differences and limits

- For a refused model week in a profile, the pin's text match on `weekly` can first drop the profile's plan week, and its root match can then drop the profile report. The pinned test calls the removal function directly and does not show this. The rewrite removes only the model week.
- Account identity (email and plan) has unit coverage only. No synthetic provider reports a plan and nothing in the runner calls the registry's identity method, so a managed heartbeat never carries `account`.
- The pin also holds back `goals`, `commands`, `tools`, `mail_request`, bot profile and bot repository fields inside readiness rows. The rewrite sends some of these and does not yet drop them after a refusal.
- The pin matches `extra` anywhere in the refusal. The rewrite requires it in the error that names the field when that field is nested.
- The pin's floor test also checks that `computer_logins_v1` survives. The fixture here does not offer it. The test instead compares the whole remaining list.
- Model time, tokens and cost are unknown.
