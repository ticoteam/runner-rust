# Synthetic Antigravity plans

The [pinned subscription contract](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/model_subscriptions.rs#L106-L110) distinguishes plan support from ACP support because earlier plan runners used a headless provider. The [login check](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/login.rs#L474-L497) opens a session and checks for offered models. The [model selection rules](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs#L422-L449) give the select menu precedence, including groups, over the older available models array.

## Fixture boundary

Both `antigravity_plan_v1` and `antigravity_acp_v1` require synthetic configuration with `integrations.profile_logins` and `integrations.antigravity_plan` set to boolean true. Disabling Antigravity in the local account list suppresses both. Older fixtures keep the generic [Connect marker](profiles.md). The runner still requires a local active subscription and matching assignment revision for a turn. A Connect cannot add an account or change a computer sign-in.

A loopback Connect accepts the usual login identifiers, optional `subscription_kind` of `antigravity_login`, synthetic status and an optional `antigravity_fixture` enum. The default is `unified`. The only legacy fallback case is `unsupported_before_link`. These are simulated login outcomes. The ACP probe starts a fixed child of the development binary in private scratch with a cleared environment. The turn adapter issues initialize, authenticate with the personal method and session/new with no MCP servers. It stops before any prompt. The check has a one-second limit inside the existing two-second queue budget and a 16 KiB total response bound. A matching successful reply with models and intact empty slot markers permits the constant synthetic subscription post. The queue remembers a successful check while retrying delivery.

The local account entry selects `antigravity_slot` of `unified` (default) or `legacy`. A cold worker gets a separate leased scratch home. The child checks its ACP arguments and fixture environment. A warm worker retains its home until eviction and must match the slot to resume. The existing scratch lease removes the home on release and identifies interrupted work for startup cleanup. The only files in the plan directory are empty markers named `legacy`, or `unified` and `selected`.

## Evidence

[Hosted test target](../tests/antigravity_plan.rs) with a local fake hub and development executable.

| Case | Assertions |
| --- | --- |
| `managed_connect_and_turn_use_separate_plan_homes` | Both offers, unified grouped menu and legacy available-models replies, fixed upload, computer still signed out, assignment released after confirmation, private empty markers observed during start, personal authentication, completed ACP reply, unchanged config and cleanup. |
| `invalid_checks_never_publish_or_release_a_plan` | Late unsupported syntax, refused authentication, wrong response ID, empty select despite older list, missing slot, unknown case, mismatched subscription kind and extra command field all fail without subscription upload. |
| `local_gate_and_assignment_metadata_are_closed` | String flags and a disabled runtime suppress offers. A stale revision, assigned slot override and invalid configured slot fail admission or parsing. |

Hosted results belong to the central run record. These checks passed on the hosted 8d5be66 revision. The generic [retry test](../tests/profiles.rs) covers the marker transport only. Probe retries, active cancellation, a crashed or parked plan child, and simultaneous plan turns need distinct managed coverage. The simulated login result omits browser interaction, real time hints and terminal diagnostics. No provider installation, account storage, credential exchange, live model check, provider conversation directory sharing, token rotation, usage query or OS user isolation is implemented by this fixture. The installed-provider contract remains open.

One delegated agent worked on assignment 81 from approximately 14:45 to 14:51 UTC on 2026-12-28. Source inspection and editing only. The coordinator handles capability ordering, hosted builds, formatting and test evidence. Agent usage categories, model time and cost are unknown. No external account, provider executable or installation was used.

At 8d5be66 [x64 verification](https://github.com/ticoteam/runner-rust/actions/runs/52319948773) and [both ARM jobs](https://github.com/ticoteam/runner-rust/actions/runs/52319948832) passed.
