# Synthetic account scheduling

The comparison records account behavior with booleans, generated test identities and per-login counters. No provider homes, credential files, tokens or login commands are used. All four local fakes are ready by default. A named isolated profile must explicitly enable a runtime. A profile marked share_operator uses the synthetic computer binding.

## Inputs

The runner's existing profiles and default_profile control selection. The optional integrations.accounts object in temporary configuration accepts the following test data.

```json
{
  "bot_profiles": {"demo": "local"},
  "sources": {"codex": {"computer": true}, "claude": {"login": true}},
  "bot_keys": {"demo": ["pi"]},
  "disabled": [],
  "signed_out": [],
  "subscriptions": [
    {"id": "plan-a", "runtime": "codex", "revision": 7, "active": true, "capacity": 1}
  ]
}
```

The profile local must already exist in this example. An attempt can reference a preconfigured synthetic subscription by id, runtime and revision. A value field is rejected. The entry's revision fences late observations and lease release after a refresh. The in-process lease tracks capacity until dropped. Accounts::readiness reports login state and Accounts::subscription_report returns bounded metadata and aggregate counters for synthetic plans.

## Behavior matrix

The following tests are in tests/accounts.rs. The coordinator reported a passing account checkpoint at a37444a. The model-catalog test was added separately. Use the coordinated GitHub Actions log for revision-specific outcomes.

| Reference surface | Behavior | Test |
| --- | --- | --- |
| profiles.rs and readiness.rs | Honor a requested profile or local bot assignment. An attempt on the computer-login contract uses the default. Missing or unavailable profiles fail admission. | legacy_and_computer_selection_are_distinct |
| profiles.rs and fallback.rs | Canonical shared and isolated login bindings, separate provider quotas, five-hour and weekly windows, model window slot, expiry and successful reset. Unknown reset holds for 30 minutes, capacity for two minutes. | shared_quota_is_isolated_from_private_and_other_providers |
| signin.rs | Source precedence follows computer, terminal, shared. Signed-out or key-off state suppresses that path. Synthetic bot grants have their own five-minute rejection holds. | sources_have_precedence_and_rejections_expire_per_bot |
| model_subscriptions.rs and subscription_refresh.rs | Check revision and active state before reserving capacity. Drop releases it. Replacing the revision invalidates prior leases. Incremental token counts retain input, cache reads and writes, one-hour writes and output. | observation_cannot_outlive_its_subscription_revision |
| accounts.rs | Preserve only recognized plan names, kind and synthetic example.test identities. Changed identities discard stale windows. Reject impossible percentages and unparseable timestamps. | account_projection_filters_private_fields_and_invalid_windows |
| hosts/codex_models.rs, hosts/claude/listed.rs and hosts/antigravity.rs | Validate and normalize injected model lists before placing them on login readiness. Incomplete Codex pagination cannot displace a prior valid report. | model_catalogs_are_complete_scoped_and_bounded |

## Open gaps and exclusions

At the timing freeze the registry was memory-only. The [post-freeze engine](account_state.md) persists counters and holds, reclaims abandoned reservations and rebuilds the fixture configuration. Account details and models remain process-local. No remote usage job, live profile probe, refresh daemon, login flow, account migration, credential import, credential rotation on disk, keychain, automatic browser helper, OAuth provider or external token renewal is exercised. The membership and capacity settings simulate server authorization for the study. The tests do not establish billing correctness, cross-machine coordination, cancellation on mid-turn revocation, complete usage provenance negotiation, all readiness fields, or the handling of older native profile layouts. No removal from the production reference is proposed.

The provider agent added this second scope starting around 11:25 UTC on 2026-12-28. Generation fences on the reservation and its destructor isolate late replies and resource release from a replacement login. The provider and account implementation reached handoff at 11:33 UTC after about 19 minutes of elapsed agent time. This work overlaps the coordinator and other agents. No per-agent token or cache breakdown, model time, wait duration or cost was available. Hosted verification was managed by the coordinator.
