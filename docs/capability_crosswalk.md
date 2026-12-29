# Session and capability assertion review

The [inventory generator](../scripts/coverage.py) pairs individual rewrite checks with
declarations in the [pinned runner][pin]. A pair identifies a shared observation.
The hosted inventory reports the result of each rewrite check at its own revision.
An unknown result supplies no pass evidence. The reference tests did not run
during this review.

## Capture and parked worktrees

| Pinned cases | What the fixtures check | What remains open |
| --- | --- | --- |
| [Capture directions and size limit][capture] | The [recorder](../src/turn/capture.rs) and [upload](../tests/capture.rs) retain start, outbound and inbound rows, preserve the user frame type and exclude synthetic text. The byte test counts a skipped row, marks truncation and keeps a later terminal event. | The recorder masks whole values and discards unknown fields. It measures the reduced rows in memory. Selective replacement within malformed text, the repeated large-frame distribution, file deletion and abandoned recording cleanup have no equivalent check. |
| [Eviction and reassignment][parking] | [Parking fixtures](../tests/parking.rs) keep active work, evict the oldest idle tree, preserve the user's stash, restore staged and unstaged contents, retain ignored notes and omit build output. A moved task reopens with its local tip and draft. | A small repository cap and explicit assignment, sharing and open-file flags replace automatic discovery. Cross-machine transfer and real open-file detection remain unproved. |
| [Interruption and restore][restore] | [Session unit tests](../src/jobs/worktrees/session.rs) reopen before and after moving a tree with a saved backup. A conflicting replacement in the integration test survives, its earlier draft remains in a recovery ref and removing the replacement draft does not trigger a second restore. | The unit test simulates an interruption. It leaves the partially removed directory in place. An unowned sibling is checked on open only. The pin's separate substitution of a different directory at the recorded parking path during cleanup remains unmapped. |
| [Space, pruning and claims][prune] | An empty destination admits a tree at 5 GiB. At 4 GiB an existing tree opens and a new branch is refused. Pruning retains edits, drafts and unpublished history even with a detached head. A held checkout resists pruning, then makes room after release. | The fixture does not fill the whole cap with empty siblings. The held task is already active before pruning. It leaves the main-lane claim arriving during a blocked Git operation, reclaimed byte counts and loss of upstream tracking untested. |

See the [capture](capture.md) and [parking](parking.md) records for the fixture
formats and individual test histories.

## Session identity

* The [legacy fixtures](../tests/legacy_binding.rs) select [native roots, shared public chat and private parent tasks][keys] from synthetic SQLite rows. The first prompt carries an interruption warning. The check does not inspect a second prompt for removal of that warning. A matching epoch admits the previous thread. A Clear excludes it across two runtimes and prevents an exact resume. A changed computer fence prevents importing the primary. These checks cover the affected thread in the [state tests][state]. Preservation of unrelated rows, fallback history on a returning machine and writes by a concurrent peer require separate evidence. A first lookup with a nonzero Clear and no stored epoch is a different case.
* The [planner](../tests/first_session.rs) saves a [first fresh or forked session][release] for an ordinary follow-up. An existing adoptable thread survives a one-off fork. A stateless chat retains no new binding. [Managed Codex turns](../tests/managed_fork.rs) check the new session reasons, distinct IDs, return to the existing parent, and exact continuation of a first child across restarts. The pin uses Claude for these releases. The managed check does not establish Claude argument order, transcript inheritance or recovery when a named fork source is missing.
* For an [unavailable continuation][source], the planner refuses a different thread. The [runner check](../tests/runner.rs) observes a start acknowledgement and an interrupted result on a mismatched ID. It does not assert the pin's review event. The managed fallback performs five [Codex capacity retries][capacity], then reopens only the named side thread for the original job. The planner separately checks that a release hint cannot redirect that source. The pin also exercises interrupted work and a different fallback provider. Its full stop, quota and checkout matrix remains open.
* The [plan switch checks](../tests/plan_switch.rs) match the [Claude A to B to A case][plan] on thread identity and resumed completions. A stale subscription rejected before launch does not exercise a missing transcript or a provider refusal on the new plan. Both replacement paths and their handoff prompts remain open.

The [import](legacy_binding.md), [first session](first_session.md),
[managed fork](managed_fork.md) and [plan switch](plan_switch.md) records
describe the rewrite's additional model, account and settlement constraints.

## Burst and negotiated offers

The [burst fixture](../tests/burst_preparation.rs) checks that readiness carries
the guest ticket and wakes a claim. The [wake predicate](../src/supervisor/burst.rs)
also leaves ordinary readiness alone. [Checkout probes](../src/jobs/burst.rs)
and the managed fixture exclude a private commit, a changed origin and a dirty
tree from readiness. They use local tracking refs. The [pinned publication and
restart cases][burst] require additional evidence of a push to the base and
recovery of a recorded turn.

The [heartbeat checks](../tests/runner.rs) share specific assertions with
[lanes.rs][lanes].

* Plan usage appears on the wire. Computer login appears only after agreement.
  An archived assignment is absent from readiness. The archived-bot link
  covers filtering only, leaving the separate capacity error parser outside it.
* For `make_page`, `fork_session_v1` and `fresh_session_v1`, the common
  assertion is membership in the advertised list. The tests do not force a
  rejection of any of those three names. Two unindexed refusals remove the
  newest available offers while preserving the remaining order.
* The [wire audit](../tests/wire_audit.rs) requires an accepted heartbeat
  before claiming against the current and 0.6.458 contracts. An old hub
  refuses Linux compute by index when offered. Every retained release,
  exact negotiation attempt counts, exhaustive rollback ordering and
  bidirectional gating remain unproved. See the [offer ledger](capabilities.md).
* The allocation link covers only the [cold Claude start acknowledgement][allocation]
  without a positive allocation flag. The rewrite waits for a grant and
  completes successfully. It does not reproduce spawn failure after that
  acknowledgement or the resulting fallback.

## Inbox workers

The [managed inbox checks](../tests/inbox.rs) exercise a boolean true login
response while the first claim is held. Two wakes during that claim lead to one
more claim. Closing suppresses further work. The binary finishes pending
results before exit. The cap check observes 24 claims and completions. The
managed batch checks ordered success IDs and null results for rejected jobs.
These overlap the [drain and wake cases][inbox]. No managed check measures the
80-second budget, maximum simultaneous requests, a wake during completion,
nonboolean poll replies or the supervisor's idle and shutdown deadlines.

The [provider cases](inbox.md) share successful structured results and removal
of temporary workspaces for the two Claude modes, Codex and Antigravity.
Claude errors, overflow and an accelerated timeout produce no usable result.
Codex rejects tool, permission, mismatch and overflow fixtures. Antigravity
rejects tool, permission and quota fixtures. The batch checks the failed suffix
collectively. It cannot establish exact error attribution, CLI flags, credentials,
real model selection, provider sandbox enforcement or a timeout on every host.

## Work record

Assignment 79 used one delegated contributor with no nested agents on
2026-12-28. The first recorded clock reading was 14:41:46 UTC during source
review. By 14:44 UTC the generator included the new links. The review used
source inspection only. Hosted inventory validation and test results belong
to the coordinating workflow and were pending at handoff. Exact start,
compile and turn times, model and wait times, cache reads and writes,
uncached input, output and cost are unknown for this contribution.

[pin]: https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src
[capture]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/capture.rs#L194-L274
[parking]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L922-L1138
[restore]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L1139-L1302
[prune]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L1303-L1542
[keys]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L178-L429
[state]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/state.rs#L698-L826
[release]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L8437-L8652
[source]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L8653-L8965
[capacity]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L4898-L4973
[plan]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L3959-L4057
[burst]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L6556-L6655
[lanes]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L490-L926
[allocation]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L2090-L2103
[inbox]: https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/inbox_rewrites.rs#L2405-L2770
