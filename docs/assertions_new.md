# Admission, recovery and cleanup assertions

This review links tests added after `ec734dd` to individual observations in the [pinned runner](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src). The [inventory](coverage.md) gives each declaration, linked check and hosted result for the recorded revision. These links describe partial coverage. Multiple rows can depend on the same scenario.

## Claims and calls

| Rewrite evidence | Shared assertion | Boundary |
| --- | --- | --- |
| [Grant selector](../src/turn/grant.rs) and [admission](../tests/attempt_grant.rs) | A Claude payer ID must be present and match the assigned subscription. A match admits the turn. A payer return at start gets one start post and no completion. A burst drain at start stops claims and yields an interrupted completion. | The selector projects identity from a synthetic marker. It omits the reference's source label and credential material. The burst case uses a paid claim and observes later requests instead of inspecting drain state. The reference payer check does not establish the rewrite's fallback or restart behavior. |
| [Delayed Claude spawn](../tests/runner.rs) | The start acknowledgement does not claim an allocated harness. A reserved claim needs no place request and an ordinary claim needs one. After spawn failure Pi completes without a second start. | Totals cover runs without giving back a place. The reference also inspects post order and host start counts. |
| [Voice recovery](../tests/voice_resume.rs) and [child expectations](../src/synthetic.rs) | The header precedes warm-up. After a child exit the call yields, resumes the same Codex thread and sends refreshed notes with the question. When replacement is required, a different thread receives a fresh hub primer before the answer. | Separate runner invocations exercise the warm exit. Replacement after a missing Codex thread shares only the new session and primer behavior with the Claude context and interrupt case. Idle exit, interrupt timing and whole-call usage remain open. |

## Provider plans and shared polling

* [Antigravity Connect](../tests/antigravity_plan.rs) accepts unified and legacy sign-in after the ACP check. Refusal reports failure without publishing a plan. The computer remains signed out. The turn stages distinct slot markers and removes its scratch home. The pin starts with an existing computer login and also checks token contents, simultaneous homes, conversation sharing, process cleanup and cancellation. Empty markers and a fixed child leave those details open.
* [Login pagination](../tests/claude_login.rs) sends 50 Claude entries followed by one Codex entry, or one empty list for no held plans. A later page failure preserves the first update. The test observes a Claude revision change where the pin checks the new Codex token.
* The same suite checks a readable pending refresh with Unix mode 0600, the old revision until acknowledgement and a zero revision on the next poll after refusal. A prepared job recovered without a result reports failure. Signed-out and unchanged fixtures report rejected and failed respectively. These are journal and response checks. They do not inspect rotated token pairs, recover actual provider files or prove an in-flight process received new values.
* The usage assertions cover weekly percentage, scoped model name, a Claude catalog slug and a Codex display name only when requested. Local records supply the data. CLI requests, cache refresh, effort lists, inactive limits and reset credits remain open.
* [Managed login tests](../tests/managed_login.rs) observe an empty live list and inbox claims after a boolean wake. With rotation enabled the acknowledged revision admits a turn. Both tests receive a true wake. The string flag changes local rotation policy. Neither test establishes background progress while an inbox claim is blocked.

## Compute, settlement and displays

| Checks | Shared observation | Remaining gaps |
| --- | --- | --- |
| [Plain compute](../tests/compute_offer.rs) | The v2 offer requires hub support, a bounded slice and Docker exclusion. Legacy plain jobs still run without proof. Residue blocks Docker. The Compose name includes the job ID. Nonzero swap disqualifies a slice and loss of a required scope prevents command effects. An unindexed refusal removes v2 while preserving v1 and the other offers. | Supplied readings and synthetic output leave systemd placement, cgroup files, sudo, sockets, container ownership and actual removal open. The retry covers one refusal. Reservation cancellation has separate rewrite evidence. |
| [Deferred completions](../tests/settlement_recovery.rs) | Recovery preserves a saved completed result. Event numbers start at one and the completion carries the last sequence. A successful replay clears pending state. The overlapping case checks both synced rows. | The pin saves a result after listing unfinished attempts. Here the result exists before replay. Neither the listing race nor a stale acknowledgement is reproduced. Two 503s and an intervening heartbeat exercise the rewrite's own retry schedule. |
| [Screen offer](../tests/screen_offer.rs) and [display lease](../src/integrations/screen.rs) | Disabled screens have no offer or readiness. Linux reports 1440 × 900 when enabled. The fixture observes a poll after advancing ten seconds. A session can name `:121`. Readiness names the bot and display only with hub support. Dropping the lease removes the display. | The poll check leaves the exact deadline and switch to a 20-second interval open. The lease test exercises sequential reuse. It does not start X servers or check concurrent directories. Managed access is view-only even with a control grant. |

## Two checkout removal paths

[Low disk cleanup](../tests/disk_cleanup.rs) removes a published clean checkout and keeps a neighboring checkout with changed tracked bytes. The pin uses Git and includes an edit hidden by an index flag. This test supplies publication and tracking facts, restores the modification time and checks the bytes again after another sweep. It leaves actual stashes, reassignment and index locks open.

[Task cleanup](../src/jobs/worktrees/late.rs) observes removal of a clean closed tree and retention of an unstaged edit with its exact bytes. The pin's closed cases include ignored generated files or a merge in progress. Neither is present here. Open-task release preserves a hidden edit, sharing the retention decision with idle session cleanup under disk pressure. Session selection, branch removal and recreation are outside that link. Both paths inject the edit before the final check. Later writes remain a race.

## Review record

Assignment 89 used one delegated reviewer and no nested agents on 2026-12-28 UTC. Source review was underway by 15:05:34. Claim, voice and ACP links came first. Polling, compute, recovery, display and cleanup links were in place by 15:08:06. The notes reached handoff at approximately 15:09. The reviewer read source and edited the crosswalk only. Inventory generation and test outcomes await the coordinated hosted run. Exact start, model time, wait time, cache reads and writes, uncached input, output and cost are unknown.
