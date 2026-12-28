# Burst preparation

Assignment 78 began on 2026-12-28 at approximately 14:36 UTC. The first implementation and tests were ready at 14:41 UTC. One delegated agent worked on the preparation module, sealed checkout probe, tests and this record. The supervisor owner integrated the calls and offer table. No builds, tests or live services ran as part of the delegated work. First compile, hosted test outcomes and usage are pending the shared comparison record.

## Wire and checkout behavior

The [pinned offer list](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L37-L82) contains `burst_preparation_v1` before a worker has a lease. The separate `burst_lease_v1` still requires a grant. The [supervisor](../src/supervisor.rs) polls desired features before reading assignments. A change to `features.burst_preparation` requests a full sync and wakes claims in that pass. The [pinned runner](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L996-L1005) polls later and queues the next sync.

On a successful full assignment read, [preparation](../src/supervisor/burst.rs) requests `GET /api/v2/runners/assignments?burst=true` only when enabled. An optional request failure or a non-array reply clears the guest list. A fetch still in progress retains its offers across syncs. The heartbeat waits up to 20 seconds for a batch, then receives a fresh wake when the batch finishes. The pinned [offer refresh](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L776-L796) and [background fetch](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/fetchrepo.rs#L719-L758) define those behaviors.

Only readiness sees the guests. An existing live assignment takes precedence, followed by the first guest per bot. Each selected guest must opt into `computer_logins_v1` for that feature to remain eligible. The original assignment list continues to drive catalog setup, instructions, watchers and backlog publication.

To prepare an offer, seed an isolated Jobs fixture using the same `owner/repo` name as `repository` and include `AGENTS.md` or `AGENT.md`. The [fixture probe](../src/jobs/burst.rs) clones a missing base from that sealed source, verifies the source, mirror and base seals and reads the local revision. It leaves existing checkouts untouched. A conflicting `config.repo`, missing instruction file, busy lock, altered origin configuration, dirty index or tree, or commit reachable only from backup refs prevents a ticket. A clean head must be reachable from a non-backup origin ref. The readiness row must also pass configuration validation. As in the [pinned checks](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/readiness.rs#L1218-L1261), runtime and login problems remain separate from checkout eligibility.

A successfully accepted heartbeat containing a string `readiness.bots[bot].burst_preparation` wakes the claim poll. An ordinary ready row cannot wake it. Existing admission, capacity and drain checks still govern claiming.

## Evidence to collect on hosted runners

| Test | Scope | Outcome at handoff |
| --- | --- | --- |
| [Managed loopback test](../tests/burst_preparation.rs) | Paused poll clock, feature changes, exact query, guest precedence and duplicate handling, first checkout, invalid configuration, conflicting repo, readiness revision and ticket, immediate claim, dirty file preservation, unavailable and malformed replies | Pending |
| [Preparation unit tests](../src/supervisor/burst.rs) | String ticket predicate, late completion retaining the offer using simulated time, distinct guest login agreement | Pending |
| [Checkout unit tests](../src/jobs/burst.rs) | Missing source or instructions, sealed origin change, clean local commit, backup-only reachability and published head | Pending |

The managed test covers the observable cases in [burst_preparation_reaches_the_heartbeat](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/readiness.rs#L1566-L1574) and [burst_preparation_heartbeat_wakes_claim](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L2657-L2663). Run `cargo test --locked --test burst_preparation` and `cargo test --locked --lib burst` on a trusted hosted revision.

## Remaining limits

The test hub stands in for assignment ownership and supplies only synthetic names. The matching sealed fixture replaces GitHub access and token requests. The managed batch processes distinct repositories serially. A real long-running clone, a late failure in a multi-repository batch, remote credential handling and platform-specific checkout paths remain untested. A ticket does not establish that a later turn rechecks the checkout, publishes its changes or recovers unpublished commits after a crash. Those turn and recovery behaviors require separate evidence.
