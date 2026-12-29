# Recovering work from a retired machine

One delegated contributor worked on assignment 120 on 2026-12-28. The first UTC reading during source review was 16:21:46. The exact start is unknown. The implementation and seven test cases were ready at 16:25 UTC. Hosted compilation and test results are pending with the coordinator. No builds, checks, tests or formatting ran locally. Model usage, cache split, waits and cost are unknown.

## Scope and decisions

The pinned [queued recovery](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L943-L1027), [history selection](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L2075-L2174) and [retired repository cases](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L5380-L5630) inform the [fixture implementation](../src/jobs/worktrees/retired.rs).

* The local worktree API accepts a recovery object on add or prepare, directly or through detail or detail_json. A fresh registration needs a queued request. An interrupted local registration resumes with its stored checkout proof.
* Recovery reads the task branch and backups directly from the sealed local source. It recognizes the fixture's link backup, the task and link prefix combination, and the older task prefix. A candidate must include the local and source task tips when present. A snapshot may extend or join them. A separate snapshot is left in place and reported through `snapshot_skipped`.
* Each nonempty commit in `published_heads` must be an ancestor of the selected tip. An absent or empty array uses `published_head`. This checks the resulting history. A newer local tip may qualify when source history exists. It does not independently prove that every commit is currently reachable on the source.
* When no source task or backup survives, even an existing local branch and a stale fetched copy cannot satisfy recovery. The runner keeps them, checks the fallback name and starts a new branch at the source's current main commit. The reply includes `recovery_branch_missing`. A lost reply can be retried with the same original and replacement names. Other operations still require the registered branch.
* A fallback name already used on the source is also rejected, extending the reference's local collision check. The existing fixture setup and clean checkout checks apply unchanged.

## Synthetic evidence

Run `cargo test --locked --lib jobs::worktrees::retired::tests` on a trusted hosted revision. All [seven cases](../src/jobs/worktrees/retired/tests.rs) use disposable local Git repositories. Each outcome is pending.

| Case | Evidence sought |
| --- | --- |
| published_history_advances_a_compatible_local_branch | Serialized detail, fast-forward through setup, unchanged publication |
| compatible_local_work_can_extend_a_newer_snapshot | Local work beyond two reported ancestors remains intact |
| separate_local_work_blocks_registration_until_a_snapshot_joins_it | Divergence keeps both branches, a merged snapshot allows retry |
| rewritten_or_incomplete_reports_leave_the_branch_absent | Rewritten source, later report and invalid ID fail before checkout |
| missing_source_ignores_a_stale_fetch_and_local_tip_on_replay | Fresh default, preserved old branch and restart with lost reply |
| fallback_must_be_new_and_match_the_record | Local and source collisions, reserved name, mismatch, missing main and preselected fallback |
| legacy_snapshot_recovers_a_deleted_task_and_reports_unrelated_work | Snapshot without task branch and skipped independent backup |

## Limits

The supervisor returns the result through its existing action response. The reference's intermediate task-link PATCH requests, server-side fallback reservation and diagnostic CLI propagation remain outside this change. Ordinary restore retains its existing more conservative backup handling. The entire restore and recovery matrix, non-main defaults, prefix collisions and external writers racing Git operations remain unproved. No live transport, account, deployment or change to an ordinary user checkout is involved.
