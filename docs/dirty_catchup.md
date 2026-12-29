# Publishing memory from a dirty checkout

The [three reference cases](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L1681-L1802) exercise a rejected push and two reasons to refuse catch-up. The earlier [task preservation work](task_preservation.md) covered the checkout changes in a linked task. This slice adds the managed main checkout and actual file-only Git pushes.

## Behavior

An eligible turn that records new memory on main attempts to publish it under the existing repository lock. The parent must already be in the known source history. The fixture source is a working copy. A fresh bare clone of its main branch receives the push so a rejection leaves the shared mirror intact. After acceptance, the existing catalog publication helper fast-forwards the clean source to that exact commit and synchronizes the mirror. No live accounts or external transport are involved.

Git reports a stale push as either a missing remote commit or a non-fast-forward. Only those rejections trigger a fetch and one retry. The managed checkout and explicit task operation share a merge preflight. It names staged paths, calculates a merge in the object store, then checks changed paths against untracked files including ignored files and their parent directories. The final fast-forward also asks Git to refuse ignored collisions. On refusal the local memory commit remains available. The turn stream keeps its generic review diagnostic. Path details stay in the local helper error.

## Hosted evidence pending

[New tests](../src/jobs/worktrees/memory/publication/tests.rs) use temporary directories and sealed fixtures. Run `cargo test --locked --lib jobs::worktrees::memory` and `cargo test --locked --test task_preservation` on a trusted public GitHub-hosted Ubuntu 24.04 revision. The full hosted suite also covers catalog and turn placement regressions.

| Pinned case or extension | Rewrite test | Assertions |
| --- | --- | --- |
| Lines 1681–1729 | `dirty_memory_retries_a_rejected_push_without_stashing` | The merged tip reaches both source and mirror. Its parents preserve the memory commit and incoming revision. The draft stays local. |
| Lines 1732–1768 | `dirty_catch_up_keeps_an_ignored_file_newly_tracked_by_main` | A file ignored through Git's local exclude list blocks the incoming update. Both local files, the committed lesson and the index survive. |
| Lines 1771–1802 | `dirty_catch_up_names_staged_paths_and_keeps_both_versions` | The error names the staged file. Staged and later edits remain distinct and the incoming file stays absent. |
| Additional publication boundary | `dirty_memory_does_not_publish_an_unrelated_local_commit` | The source and mirror stay put when local history predates the new lesson. Both local commits remain readable. |

## Limits and record

Registered and task-session checkouts retain local memory commits. Their explicit catch-up operation does not publish to main. The new path uses merges for divergence. Clean rebases, automatic resolution of simultaneous lesson appends, durable retries after a refusal, concurrent external changes during publication, and recovery between updating the source and synchronizing the mirror remain outside this evidence. The tests call the checkout helper directly. No end-to-end provider, live network or cross-platform result is claimed.

Assignment 113 began around 2026-12-28 16:00:57 UTC. At 16:02 UTC the contributor chose a disposable bare receiver and shared the collision checks with linked tasks. At 16:05 UTC four tests and this record awaited coordinated hosted verification. One delegated contributor, no nested agents. No local build, tests, lint or formatting. Compile and execution outcomes, retries, costs, model time, cache counters and token totals are unknown here.
