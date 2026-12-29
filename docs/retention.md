# Finished outbox retention

The pinned [state module](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/state.rs#L116-L148) uses a rowid window. Each transition to `synced` can remove three of the oldest synced attempts with rowid at most the maximum attempt rowid minus 200. Newer attempts in any phase contribute to the cutoff. The [turn](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L2297-L2358) and [recovery](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L654-L685) callers mark an accepted result synced and retain refused results as historical. The reference test `finished_runs_are_forgotten_a_few_at_a_time_and_their_space_goes_back_at_the_next_start` checks the batch size, old active and historical rows, event and input deletion, and file shrinkage after restart.

## Native synthetic state

[Settlement](../src/shared.rs) records `synced_journals` ownership in the same SQLite transaction that publishes an accepted completion. The previous active owner must exist. The recovery path uses the same transition if a stop left the accepted completion in `done` before the projection changed. A lost lease leaves a historical attempt. Its SQLite cursor is the last acknowledgment in the journal, because the saved `last_seq` can include rows the hub never accepted. A refused result reads the cursor the same way. Older, unmarked history stays in place.

[Cleanup](../src/retention.rs) runs after settlement commits. It applies the reference rowid window and three-attempt limit. On Unix it opens the temporary runner-state directories without following links. It checks for pending and lost markers, locks both the completion and journal, and replays the journal read-only. A complete native sequence, no pending upload, a matching last acknowledgment and a recognized completion are required. Imported, retired, ambiguous, linked or busy files stay. The native writer stores events in the journal. Separate SQLite events or inputs can belong to another writer, so either blocks deletion of the entire attempt.

An immediate transaction rechecks the rowid, ownership, phase, completion and acknowledgment. It replaces each removed attempt and its ownership record with a compact ID in `pruned_journals`. The claim path consults that table to suppress a duplicate after the done file disappears. Only after commit may cleanup unlink the verified journal and then the done file, using the held directory descriptors and checking file identities again. Startup recovery requests SQLite `VACUUM` only if more than half the database pages are free.

## Tests and limits

Use trusted standard GitHub-hosted Ubuntu 24.04 x64 workers. Run `cargo test --locked --test retention` for the [engine tests](../tests/retention.rs) and `cargo test --locked --lib retention::` for the read-only inspection test. The engine tests seed the post-acceptance crash boundary in private temporary directories. A loopback listener checks for unexpected HTTP connections.

| Test | Assertions |
| --- | --- |
| `sync_removes_three_old_runs_at_a_time_and_restart_reclaims_space` | Oldest first in batches of three, 200 remaining rows, startup page count reduction with another connection open, duplicate suppressed by ID |
| `unowned_lost_imported_and_conflicting_evidence_survives` | Active, historical, unmarked, lost, imported and mismatched records survive alongside shared events and inputs |
| `linked_files_and_locked_journals_stay_in_place` | A symlink, hard link and locked log survive while an eligible neighbor disappears. Subsequent ordinary replay reports the lock |
| `rowid_boundary_and_failed_tombstone_insert_keep_the_original_files` | The first 200 rows stay. A synthetic SQL abort rolls the next deletion back. A later sync retries it |
| `inspection_preserves_unacknowledged_torn_and_unknown_records` | No repair during cleanup, no deletion with a dangling pending link, no opening a linked delivery directory |

The experiment assumes one cooperating supervisor, private synthetic state and no concurrent outside mutations. File locks are advisory. A crash or unlink error after commit can leave redundant files. There is no orphan sweep and the ID table grows with completed attempts. Cleanup examines at most twelve candidate IDs per sync, so persistent ambiguities at the head can delay later cleanup. Native journal validation requires canonical encoding and can conservatively retain older formats. Non-Unix file pruning is disabled. Page counts measure logical SQLite size. Physical disk recovery, power loss, concurrent directory replacement, concurrent external SQLite writers and cleanup latency remain unproved.

One delegated agent reviewed the reference by 12:08 UTC on 2026-12-28 and wrote cleanup, tests and notes through approximately 12:14 UTC. No nested delegation or local verification. The coordinating run owns hosted results. At handoff the test outcomes, model time, cache reads and writes, uncached input, output and cost were unknown.
