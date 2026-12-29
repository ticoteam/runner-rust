# Follow-up receipts, Claude usage and package checks

Assignment 104 compared the assertions through `c1fbcea` with the
[pinned source](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src).
The [inventory](coverage.md) links individual declarations and reports rewrite
results by revision. Each link covers only the observation described below.

## Delivering follow-ups

* The [Codex batch](../tests/runner.rs) and [child checks](../src/synthetic.rs)
  exercise three distinct messages. The first earns one acknowledgment. After
  refusal the next message cannot overtake the refused one. Both reach a
  second prompt once, the duplicate body stays out and neither remains
  undelivered. The [pin](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs#L2597-L2650)
  also tests an already persisted carry on a later turn. That starting state,
  the timing of intermediate acknowledgments and a carried suffix whose IDs
  sort differently from delivery order remain unverified.
* The [interruption tests](../tests/cut_steer.rs) share the single steer,
  interrupted outcome and acknowledgment decision with the pinned drive
  cases. The late read during interruption leaves no undelivered ID. The
  extra 404 and 503 cases share an acknowledgment **attempt** with the
  [execution test](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L5865-L5875).
  That test only checks whether a request appeared. It does not establish
  retry count or acceptance.
* [Abrupt restart](../tests/input_recovery.rs) shares the interrupted result
  for an unfinished attempt and suppression of an already synced result with
  [state recovery](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/state.rs#L861-L892).
  The listing race remains unverified. As described in [input recovery](input_recovery.md),
  including the unread ID on restart changes the wire result. The pin reports
  that ID on a live interruption. Its startup transaction omits the ID.
* [Pi queue snapshots](../tests/pi_settlement.rs) clear unused work and
  prompt again while active. The [managed child](../tests/runner.rs) also
  accepts a steer and requires a second prompt for returned text. It keeps
  the original answer when the queue is empty. This second prompt can cross
  a turn boundary. Only the adapter test checks continued activity. During
  Stop a rejected steer still permits clear before abort and interrupted
  status. Process survival and recovery of long queued text remain open.

The [Pi reuse race](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L3848-L3949)
stays unverified. The pin permits a newer turn to start before the first
steer reply. The rewrite [waits for settlement](pi_settlement.md) and injects
duplicate replies only after reuse. Rejection before and after settlement
and cancellation of idle extension dialogs have separate rewrite checks.

## Claude accounting

The [adapter tests](../tests/claude_reset.rs) exercise synthetic frames and
in-memory snapshots. The [pinned cost tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L6126-L6345)
include a fake process and files.

| Shared assertion | Limits |
| --- | --- |
| Fresh spend equals the reported total. Resumed and forked spend exclude the saved balance. A missing or unreliable baseline leaves cost unknown while usage survives. | The cold resume uses a summary. A warm model rollback shares only the invalidation decision. Multiple priced results after a warm start have separate rewrite coverage. |
| The newest checkpoint wins across large messages. An incomplete search without a checkpoint leaves cost unknown. | In-memory bounds leave physical chunk boundaries, file lookup and read errors unverified. |
| Model growth supplies missing summary counts. A result without usage can retain pending streamed tokens. Main and child requests have separate output values. | No actual compact command or steer cuts off the adapter fixture. The reset case deliberately loses price. Repeated content blocks and interleaved request updates in the [request test](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L7470-L7518) remain open here. |
| Exit with an unfinished request drops the price. Total writes survive. The known one-hour count survives only when no writes of unknown duration follow. | The fixture checks writes after an assistant frame on a fresh turn. The pin also checks resumed streaming and exact aggregate input and output. |

## Package cleanup

The [wheel cache tests](../tests/disk_cleanup.rs) and the
[pinned checksum case](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/disk_clean.rs#L5037-L5119)
share removal with matching bytes and retention for a missing hash, wrong
member, changed bytes, browser data or private key name. Raw binary input,
metadata size and a restored modification time are additional rewrite probes.
Forced removal and a listed symlink targeting a sign-in file remain open.

Temporary installations share removal of listed Python and scoped npm
members, retention of an unlisted sign-in file and protection of browser
data inside a package. The rewrite checks the containing directory. Adding
the file or profile **after** planning a clean checkout remains unverified.
Only the valid removal control overlaps in the temporary digest test. The
[stricter digest policy](package_cleanup.md) can retain installations the
pin would remove by path membership alone.

## Evidence record

The [development log](development.md) records the failed SQLite binding at
`db6270b` and the successful retry at `563bd28` on
[x64](https://github.com/ticoteam/runner-rust/actions/runs/52326401982)
and [both ARM hosts](https://github.com/ticoteam/runner-rust/actions/runs/52326402013).
That retry covers the first seven Claude cases, package tests, restart and
acknowledgment failures. It predates the five cold transcript cases, Pi
settlement and managed batch changes. Those checks and this inventory
revision await coordinated hosted results in this review.

One delegated reviewer read source and edited the crosswalk on 2026-12-28
UTC with no nested agents. Review was underway at 15:37:27. The mapping
edit was in place by 15:39:13 and the notes reached handoff around 15:40.
No builds, test runs or inventory generation
ran locally. Exact start, model and wait time, cache reads and writes,
uncached input, output and cost are unknown.
