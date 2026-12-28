# Worktree heartbeat reports

The reference [heartbeat](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L1031-L1045) sends the latest [inspection](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L1462-L1488) with its [backup status](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L4046-L4066).

The synthetic runner stores observed commit, file count and divergence with the existing atomic registration after a worktree operation. A transition clears obsolete inspection data. The copied commit comes from the last successful fixture backup, so a later local commit advances only `last_commit`. A failed explicit backup adds a fixed `backup_error` and keeps the previous successful copy. A supplied `updated` value of up to 40 bytes becomes `record_updated`. The supervisor controls which fields the loopback hub receives.

`Jobs::heartbeat_worktrees` reads small registration files in the private fixture state and returns reports ordered by link ID. There are no Git commands, checkout traversals or waits for repository locks during collection. The collector excludes local paths, preservation folders, task IDs and action input. It skips malformed records, links with mismatched filenames and files above 64 KiB.

## Verification and limits

The hosted test command is `cargo test --locked --lib heartbeat_reports_last_inspection_and_last_copy_independently`. It creates a temporary local repository, backs up a commit, commits again and makes an uncommitted edit. A new Jobs instance must report both distinct commit IDs, retain the timestamp, count the draft and exclude private fields. The test also exercises malformed records and an oversized timestamp. Hosted results are pending. The supervisor's mixed refusal test is tracked separately.

An external edit or a direct provider write can remain invisible until another worktree inspection. There is no periodic remote worktree listing, background backup scheduling, directory size or activity scan in this slice. Failed backups expose a generic reason. The registration scan still scales with the number of stored links. No latency or platform measurements are claimed.

One delegated contributor chose to persist inspection results at 2026-12-28 14:17 UTC and handed off the collector at 14:19 UTC. Exact start, usage and hosted build times are unknown here. No local checks ran.
