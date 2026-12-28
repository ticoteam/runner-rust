# Heartbeat capabilities

The [pinned base list](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L37-L82)
has 35 entries. [Heartbeat assembly](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L165-L181)
adds five in order, including unconditional plan usage. The [supervisor](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L874-L885)
appends one more for a managed burst lease. The 41 positions below describe the union across hosts.
Filtering an unavailable offer closes its position in the transmitted list.

The [previous supervisor at 4a3d4aa](https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/src/supervisor.rs#L373-L385)
sent positions 1–4, 10–12, 19, 18, 22, 25 and 28, then 6–8 with
`integrations.profile_logins`. That was 12 or 15 names, zero extras and 26
names never sent. Login actions came last and allocation preceded threads.
Those counts compare inventories before platform gates and refusal holds.

At [919fcdc](https://github.com/ticoteam/runner-rust/actions/runs/52316571136), the managed runner sent 19 names by default, one additional Linux name, three optional profile actions and one managed burst lease. The wire order, repeated whole-list refusal, cold allocation, parent preservation and fallback restart checks passed on x64 and [both ARM hosts](https://github.com/ticoteam/runner-rust/actions/runs/52316571139).

At ad14952 the offer table added two base names and three gated offers. It sends 21 by default and at most 29, with 12 held out of the implementation and no extras. Nine withheld names belong to the base list and three to conditional offers. The new managed cases passed in the [ad14952 x64 test phase](https://github.com/ticoteam/runner-rust/actions/runs/52317677414). That job later failed Clippy. Rollback ranks now use the reference position directly.

[Current offer changes](../src/supervisor/offers.rs) add voice recovery and three gated names. This puts the proposed set at 22 default, up to 33 including Linux and opt-in fixtures. Five base entries and three conditional names remain withheld. These additions passed [522 x64 checks at 8d5be66](https://github.com/ticoteam/runner-rust/actions/runs/52319948773).

Opt-in plan relay and compute fixtures bring the maximum to 35 on Linux. The relay carries a synthetic revision. Compute requires both a server feature and a local resource fixture. The opt-in Linux screen fixture adds one conditional name for a maximum of 36. These cases passed [x64 verification](https://github.com/ticoteam/runner-rust/actions/runs/52321809416) at fff8bce. The managed browser fixture adds the final conditional name, bringing the opt-in maximum to 37. Four base names for network exits were withheld then. The [synthetic model fixture](model_fixture.md) adds three independently gated positions to this series, for a Linux maximum of 40 and no change to defaults. An independent opt-in [browser fixture](browser_exit.md) adds the last position. The maximum on Linux becomes 41. This is an offer count. The fixtures cover a bounded subset of the behavior behind those names.

The [managed heartbeat matrix](managed_capabilities.md) passed on [x64](https://github.com/ticoteam/runner-rust/actions/runs/52324777455) and [Linux and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52324777575) at 88d0a14. Its opt-in and refusal checks cover the posted arrays. The ledger below separately describes the work behind each offer.

## Offers and evidence

**Send** means the synthetic runner offers this by default. **Gate** names
the condition. **Omit** marks a missing offer even when the runner can handle
part of the work. Each link points to a test of the stated behavior or the
closest related check where the contract remains open. A test of a helper,
adapter or partial behavior cannot establish a complete managed turn.

**Send #** is the one-based position in the pin. **Drop #** ranks the same
name for an [unindexed refusal](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L120-L163).
The [lease takes precedence](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L280-L292).
The smallest rank present goes first. An indexed refusal uses the zero-based
position in the actual posted array.

| Send # | Drop # | Capability | Offer | Behavior covered and remaining gap |
| ---: | ---: | --- | --- | --- |
| 1 | 41 | `task_lanes_v2` | Send | [Busy lanes and bot fallback](../tests/placement.rs#L160) include an expired refusal. [Managed recovery][lane] releases a lane after worker failure. |
| 2 | 40 | `session_roots_v1` | Send | [Parent and child placement](../tests/placement.rs#L23) and [shared task history](../tests/continuity.rs#L160) select the parent session. |
| 3 | 39 | `task_goals_v1` | Send | [Executable goal controls](../tests/native_goals.rs#L427) check one receipt and control handling. Provider-specific behavior is tracked in [native goals](native_goals.md). |
| 4 | 32 | `capacity_continue_v1` | Send | [Overload after action][capacity] requires the original thread. The desired feature still governs continuation. See [provider evidence](capacity_provider.md). |
| 5 | 33 | `source_continue_v1` | Send | [Negotiated source identity][source] survives a retry without another prompt. [Managed fallback](../tests/managed_fork.rs) checks job mismatch and an exact resume. |
| 6 | 36 | `model_sign_out_v1` | Gate on profile logins | [Profile queue][login] signs out before the first heartbeat and prevents the turn. The pin offers this unconditionally. |
| 7 | 35 | `model_remove_v1` | Gate on profile logins | [Confirmed removal](../tests/profiles.rs#L290) retains other tools and cleans assignments. The pin offers this unconditionally. |
| 8 | 34 | `model_connect_v1` | Gate on profile logins | [Connect retry](../tests/profiles.rs#L428) uses a fixed marker. The pin offers this unconditionally. Actual provider sign-in is outside the fixture. |
| 9 | 19 | `claude_login_v1` | Gate on claude_login | [Managed rotation and inbox wake](../tests/managed_login.rs) and [relay fixtures](claude_login.md) cover revision markers, leased refresh, usage and simulated restart. Credential files and immediate token delivery remain unproved. |
| 10 | 31 | `turns_at_once_v1` | Send | [Concurrent providers][concurrent], [one local slot][serial] and [paused claims][paused] exercise scheduling. Changing limits mid-turn remains unproved. |
| 11 | 30 | `private_lanes_v1` | Send | [Private placement](../tests/placement.rs#L23) preserves task isolation. The pin keeps this compatibility marker without a separate dispatch branch. |
| 12 | 29 | `model_subscriptions_v1` | Send | [Revision and capacity fencing](../tests/accounts.rs#L113) and [managed calls](../tests/voice_turns.rs#L224) use synthetic grants. Actual plan homes remain outside scope. |
| 13 | 5 | `inbox_rewrites_v1` | Gate on inbox fixture | [Managed synthetic rewrites](../tests/inbox.rs) poll, claim and complete using isolated Claude children. The poll only handles a wake bit. |
| 14 | 4 | `inbox_rewrites_v2` | Gate on inbox fixture | [Codex and Antigravity dispatch](../tests/inbox.rs) with a closed fixture protocol, no tools and failure controls. |
| 15 | 12 | `attempt_credentials_v1` | Gate on attempt_grants | [Per-turn grants](../src/turn/grant.rs) match a closed synthetic marker and a registered plan. Only the selected provider is eligible. Credential bytes, OAuth and per-user homes are excluded. |
| 16 | 27 | `model_subscription_activation_v1` | Send | [Selected-hop activation](../tests/subscription_lifecycle.rs#L77) requests only the chosen runtime and frees capacity. The [driver](../src/turn.rs) delegates to the account registry. |
| 17 | 28 | `browser_exit_v1` | Gate on browser_exit_fixture | [Managed exchange](../tests/model_fixture.rs) checks selection, two fixed pages, refusals and cancellation. No external sites or system browser proxy. |
| 18 | 26 | `threads_v1` | Send | [Audience-scoped threads](../tests/continuity.rs#L130) exclude invisible history. [Managed completion][threads] checks direct and nested parents. |
| 19 | 25 | `harness_allocation_v1` | Send | [Start grants](../tests/placement.rs#L260) report allocation. [Managed allocation](../tests/runner.rs) checks the provider boundary. Host memory enforcement remains unproved. |
| 20 | 24 | `make_page` | Send | [Provider checkout](../tests/checkout_turn.rs#L179) uses fresh page scratch and cleans up. [Session selection](../tests/continuity.rs#L160) forbids reuse. Page publication is unproved. |
| 21 | 22 | `fork_session_v1` | Send | [Managed Codex fork and return](../tests/managed_fork.rs) checks distinct IDs and parent reuse. [Claude arguments](../tests/continuity.rs#L63) leave the managed Claude path unproved. |
| 22 | 21 | `fresh_session_v1` | Send | [Managed session fencing][fresh] starts fresh. [Codex return](../tests/managed_fork.rs) checks carried input and preserves the original binding. |
| 23 | 18 | `plan_switch_resume_v1` | Send | [Managed plan switch](../tests/plan_switch.rs) moves a Claude thread across synthetic subscription plans. Account changes rotate the process key. Live provider portability remains untested. |
| 24 | 17 | `voice_sessions_v1` | Send | [Resident children](../tests/voice_turns.rs#L167) replace questions and close during replies. Only text with synthetic subscriptions is exercised. |
| 25 | 16 | `push_hints_v1` | Send | [Prefetch and promotion](../src/jobs/worktrees/turn/freshness/tests.rs) use disposable repositories. [Event timing gaps](fetch_fresh.md) remain. |
| 26 | 15 | `voice_session_resume_v1` | Send | [Codex call recovery](voice_resume.md) stores a completed primer and tests restart and stale owners. No Claude transcript restoration. |
| 27 | 14 | `voice_inputs_v1` | Send | [Targeted wakes](../src/turn/voice.rs#L408) check registration and cleanup. [Managed calls](../tests/voice_turns.rs#L142) inject a hint, with polling still available. |
| 28 | 13 | `relay_hints_v1` | Send | [Importer polling](../tests/jobs.rs#L193) and [notice routing](../tests/delivery_notices.rs#L42) cover hints. The full harness relay and its five-minute backstop remain unproved. |
| 29 | 11 | `model_exit_v1` | Gate on model_exit_fixture | [Control socket, receipt and removal](../tests/model_fixture.rs) exercise a loopback grant. Real provider accounts are outside the experiment. |
| 30 | 10 | `antigravity_plan_v1` | Gate on Antigravity plans, profile logins and an enabled Antigravity runtime | [Fixture plan selection](antigravity_plan.md) stages a disposable plan home. Real installs and OAuth remain outside scope. |
| 31 | 9 | `model_exit_claude_v1` | Gate on model_exit_fixture | [Claude exchange](../tests/model_fixture.rs) uses the beta route and filtered headers. Incremental provider responses remain unverified. |
| 32 | 8 | `model_exit_codex_v1` | Gate on model_exit_fixture | [Codex exchange](../tests/model_fixture.rs) uses compact and a fake response. End-to-end connection with a separate turn relay remains unproved. |
| 33 | 7 | `burst_preparation_v1` | Send | [Burst guest preparation](../tests/burst_preparation.rs) requests offers only after negotiation, checks sealed fixture repositories and wakes claims on readiness. |
| 34 | 6 | `antigravity_acp_v1` | Gate on Antigravity plans, profile logins and an enabled Antigravity runtime | [Managed ACP check](../tests/antigravity_plan.rs) uses the selected synthetic slot and a private child before reporting success. |
| 35 | 3 | `compute_jobs_v1` | Gate on Linux | [Paused claims][paused] and [compute recovery][jobs] cover assigned jobs. Only [bounded fixture commands](jobs.md) run. |
| 36 | 38 | `screen_v1` | Gate on Linux, top-level screen setting, local display fixture and server | [Synthetic display](screen_offer.md) exchanges a fixed pixel on an accepted WebSocket. Real screen capture, control and general RFB clients remain unsupported. |
| 37 | 23 | `browser_v1` | Gate on browser_fixture | [Managed synthetic browser](browser_ready.md) polls commands and reports session state for two fixed pages. No native Chrome window or external navigation is enabled. |
| 38 | 20 | `plan_usage_v1` | Send | [Weekly reports](../tests/subscription_lifecycle.rs#L417) exercise Claude plan usage and retry from a saved reading. Live usage queries remain outside scope. |
| 39 | 37 | `computer_logins_v1` | Gate on config and every live candidate | [Computer profile selection](../tests/runner.rs) after the server handshake. Also checks duplicate and archived assignments and an incompatible second bot. |
| 40 | 2 | `compute_jobs_v2` | Gate on Linux, server and fixture | [Managed compute cases](../tests/compute_offer.rs) use simulated resource readings and Docker access. Jobs reserve a share of the work budget. OS isolation and a Docker daemon remain unproved. |
| 41 | 1 | `burst_lease_v1` | Gate on managed burst | [Burst cutoff][burst] exercises a received lease. The [lease clock](../src/drain.rs) records a grant from a heartbeat or claim before this name can appear. |

[lane]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L1480
[capacity]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L1592
[source]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L1401
[login]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L1263
[concurrent]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L495
[serial]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L814
[paused]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L729
[threads]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L1068
[fresh]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L560
[burst]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L853
[jobs]: https://github.com/ticoteam/runner-rust/blob/4a3d4aa53a75e2bd5fda052e7e4d05af770540d8/tests/runner.rs#L877

### What acceptance changes

The [pinned check-in](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1240-L1255)
uses the accepted voice and relay hints to select polling behavior. The
rewrite now uses the accepted list after rollback. [Hint state](../src/integrations/hints.rs) tracks stream readiness, keepalives, disconnects, changed releases and distinct 25 and 55 second quiet limits. The [importer](../src/jobs/side/sync.rs) receives its push state from the supervisor. A [loopback test](../tests/idle_transport.rs) compares config reads after a 422 against the accepted case. Live timing under load remains open.

The Linux job offer is separate from the desired feature
`readiness_compute_jobs`. [Maintenance field checks](../tests/runner.rs)
cover the latter's effect on `readiness.compute` and `compute_running`.
The simulated plain-job reading does not qualify the host for v2.

## Refusals and verification

Two [managed runner tests](../tests/runner.rs) cover distinct claims.
`heartbeat_offers_follow_managed_features_in_wire_order` exercises both login
settings. A grant adds the lease to the second post. Two whole-list refusals
remove the lease first, then Linux jobs or, elsewhere, relay hints. Plan usage
survives both. `allocation_is_reported_at_the_provider_boundary` checks the
second reservation and both start requests. Codex, Pi and Antigravity report
allocation. Cold Claude waits for admission before launch. The [managed fork tests](../tests/managed_fork.rs) cover
`fresh_and_forked_claims_carry_input_without_replacing_the_parent` and
`busy_fallback_reopens_only_for_its_job_while_primary_is_limited`.
All passed at 919fcdc. The expanded wire order, computer profile, plan switch, inbox and preparation tests passed at ad14952.

The [supervisor](../src/supervisor.rs) allows up to 20 posts per check-in.
[Negotiation](../src/supervisor/heartbeat.rs) remembers refused names for 600 seconds per supervisor.
`indexed_refusals_keep_the_other_features_until_reprobe` covers multiple
indices and ignores an unrelated nested field. The [mixed refusal test](worktree_report.md)
also checks the posted bodies and independent expiry. These tests passed in
the [earlier x64 run at 693b7c0](https://github.com/ticoteam/runner-rust/actions/runs/52314015804).

The [current schema](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/contracts/runner/requests.json)
includes both versions of compute jobs and inbox rewrites. The
[0.6.458 schema](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/contracts/runner/releases/0.6.458/requests.json)
includes neither pair. A schema enum can also include retired names.
The [wire checks](../tests/wire_audit.rs) cover these two contracts. The
older synthetic hub refuses `compute_jobs_v1` at its actual array index
if present. The audit requires an invalid request for that refusal and
a valid accepted heartbeat before claiming.
They cannot establish that every supported server accepts each advertised
subset or that an accepted capability works.

## Work record

Assignment 73 used one delegated contributor with no nested agents. The first
clock observation was 2026-12-28 14:29:16 UTC during comparison. The ledger
was handed off at 14:35 UTC. Exact start
is unknown. No local build, formatting, lint or test ran. The initial revision passed hosted verification as recorded above. First compile and turn,
model and wait times, cache reads and writes, uncached input, output and cost
are unknown for this contribution.

## Admission during heartbeat changes

The initial admission sequence and polling checks passed on [x64 at 49dc9b1](https://github.com/ticoteam/runner-rust/actions/runs/52387023551). A separate cleanup test failed. The follow-up also starts with a zero-place limit and repeats each pause across two heartbeat requests. This exercises zero active turns even if settlement of a previous attempt takes longer than expected.

* [The managed capacity fixture](../tests/heartbeat_capacity.rs) exercises the [reference heartbeat sequence](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L2563-L2602). A loopback hub gives a three-place runner one place, pauses admission and omits the limit. It withholds completion receipts and records which heartbeat preceded each claim. The first turn must settle during the pause. Three more must each reach completion before any of their receipts is released. Every heartbeat must still report three places. A final restart request drains the fixture.
* The [polling tests](../src/supervisor/polling.rs) check that stable bodies omit nested clock and free-space samples, retain array order and serialize keys in order. A separate schedule exercises work availability, a queued hint, a pending claim retry and waking a sleeping poll after a turn finishes.
* The reference [yields after a second or a completion](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1589-L1596). Here the supervisor checks completions and due maintenance before every new claim. After a successful claim it also serves one already queued notification before asking again. A pending claim replay retains priority over notifications. No new timer was added.

The managed check uses distinct bots with start reservations disabled. The polling unit test does not measure throughput or prove a wall-clock bound on a busy stream. Earlier workload measurements predate this change.
