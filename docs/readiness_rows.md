# Assignment-aware readiness

Assignment 128 covers synthetic reports for the [pinned runtime and bot checks](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/readiness.rs) and [profile selection](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/profiles.rs). See also [account state](account_state.md), [burst preparation](burst_preparation.md) and [service fixtures](services.md).

## Implementation

The [supervisor](../src/supervisor.rs) first gathers primary and distinct guest assignments. After the computer-login handshake, the [composer](../src/accounts/readiness.rs) reads one snapshot of synthetic account state. It releases the registry lock before parsing bot manifests. This path acquires no turn leases. The [heartbeat serializer](../src/supervisor/heartbeat.rs) separates named profile metadata from runtime rows and applies existing account and usage feature gates. Failed snapshot reads propagate to the caller.

In legacy mode a requested profile takes precedence over a local bot assignment and the configured default. The unnamed login owns computer usage. With computer logins enabled, the configured default owns computer usage and supplies each bot's profile. A named login's private readings stay on its profile report. A subscription reading projected onto the computer login can survive a missing login or an assignment list containing only named profiles.

Runtime status prioritizes rejected, failed, missing, unknown and ready in that order, with alphabetical ties. Only selected logins participate. The computer login supplies the fallback for an unused runtime. Key metadata carries a fixed variable name and source for a ready unnamed Codex or Claude login. Bot rows consult their own selected login. On the wire, rejected bot sign-ins read as failed. A covered bot can still be ready. Pi runtime status summarizes missing grants. A refusal recorded on one granted key blocks only its bot.

The optional `integrations.accounts.probes` fixture maps profile names, including the empty name, to runtime observations. Supported values are `ready`, `missing`, `failed`, `unknown` and `unwritable`. For example, `{"lab":{"codex":"unwritable"}}` gives just that login a fixed session-folder problem. A probe cannot create a login or override a current rejection. Each report reads the latest allowed account metadata from the registry. No account values are stored in the probe fixture.

## Case mapping

Run `cargo test --locked --test readiness_rows` on a trusted hosted revision. All cases in [the test file](../tests/readiness_rows.rs) await hosted verification at handoff.

| New test | Pinned cases | Observable checks |
| --- | --- | --- |
| `worst_used_login_does_not_own_the_computers_windows_or_key` | `the_own_logins_windows_stay_on_a_computer_whose_worst_row_is_a_named_profile`, `the_own_logins_key_source_stays_whichever_row_is_shown` | Mixed ready and missing profiles, higher-priority rejection, key metadata, distinct percentages and named-only reporting |
| `named_default_and_folder_failure_follow_the_negotiated_login` | `computer_login_named_default_publishes_its_windows_and_folder_problem`, profile selection in `computer_login_selection_waits_for_the_server_handshake_and_survives_rollback` | Legacy local assignment, absent requested profile, named default, weekly window and folder problem isolation |
| `subscription_usage_survives_missing_login_and_coverage_is_per_bot` | `a_plans_windows_go_up_from_a_computer_not_signed_in_itself`, `a_bot_a_subscription_signs_in_reads_signed_in_and_one_without_it_still_reads_missing` | Plan and attempt attribution, wrong-runtime coverage, missing and rejected sign-ins for covered and bare bots |
| `pi_grants_and_refusals_are_scoped_to_their_bot` | `a_bot_key_runtime_is_ready_per_bot_by_its_own_grant`, `a_refused_bot_key_is_a_problem_for_that_bot_and_not_for_the_others_on_its_runtime` | One missing key, gateway exemption, isolated refusal, wire sign-in and synthetic hold expiry |
| `frozen_probe_uses_latest_account_only_while_ready` | `a_composed_row_shows_the_account_read_last_not_the_one_the_probe_stored`, `a_row_that_is_not_ready_shows_no_account` | Two successive synthetic identities under one observation, suppression in four non-ready probe states and after a turn refusal |
| `managed_post_separates_profiles_and_includes_distinct_guest_logins` | `relationship_worker_is_ready_without_a_checkout` and the runtime/document composition paths | Loopback post, guest veto of computer logins, local profile assignment, selected missing guest, separate profile list and absent relationship checkout |

## Limits and timing

These fixtures exercise report composition. The CLI doctor still has separate diagnostic and admission checks. Assignment subscription hints and Pi grant summaries do not authorize a turn. Actual claim admission, provider-specific key discovery, home selection, probe timers and wakeups, credential changes, live account reads, session-directory permissions, grant refusal text, permission warnings, runtime version and command discovery, and server fallback for unsupported folder reports remain outside this evidence. Detail strings summarize synthetic statuses. The registry retains its existing 300-second refusal simulation. Coverage of the posted JSON here is limited to one negotiated loopback scenario. No production removal is proposed.

One contributor, no child agents. Work started at approximately 2026-12-28 16:48 UTC. Initial source and tests were handed off at 16:54 UTC. Earlier code assembled bot rows before account selection and replaced the runtime report afterward. Following the guest path showed why composition had to wait until every selected guest had a vote. First compile, hosted results, elapsed model time, waits, cache reads and writes, uncached input, output and cost are unknown to this contributor at handoff.
