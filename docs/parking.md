# Synthetic task session parking

Scope covers the [session worktree cases in gittests.rs at c4cf6bd113](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L922-L1542) and the [capacity constant](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/sessions.rs#L63). This extends [task checkout preservation](task_preservation.md). Fixtures use temporary sealed repositories and no account or external Git service.

## Opening and maintenance

An explicit `task:<id>` lane with a configured fixture repository and no attached worktree opens a session on `tico-session/<id>`. The id must match the declared session task or, when absent, the task itself. Task identifiers, repository seals, Git registration and checkout branch are checked. Personal, page, memory pass and shared workspace requests skip this placement. An explicit attached worktree keeps its existing lifecycle. The task turn holds the same link and directory locks as maintenance, even after releasing the repository lock.

Each operation below uses the local `Jobs::worktree` interface with `repo` and `task_id`. Session paths and links are generated internally. A checkout being used by a turn or awaiting a file publication is ineligible for parking.

| Operation | Conditions and result |
| --- | --- |
| `session_open` | Reuses a verified session before considering disk space. A new checkout requires at least 5 GiB when `free_bytes` is supplied. Capacity defaults to 30 per repository. Fixtures can lower `session_cap` to exercise the boundary. Empty folders do not count. At capacity the oldest eligible directory by modification time goes first. |
| `session_park` | Checks ownership, pending operations and local work, saves three trees under a private ref and removes the idle checkout. The branch remains local. |
| `session_prune` | Also requires a clean index and worktree, no loose drafts and a tip reachable from the sealed source's main branch. Removes the branch with an expected-tip check. |
| `session_moved` | Requires explicit false values for `assigned_here`, `shared_here` and `held_open`. The directory, index and HEAD log must all be at least one day old. Uses the same preservation path as cap eviction. |

The synthetic inputs `active_tasks`, `held_tasks` and `busy` supplement the actual checkout locks. Missing free space means no simulated disk pressure. Assignment, open file and disk observations come from fixture inputs. No host polling, automatic moved-agent discovery or periodic low-space scheduler is included.

## Preservation and interruption

The archive commit records working files and has three parents for HEAD, the user's index and loose files. A temporary Git index builds each disk tree from unfiltered bytes and executable bits. The user's stash stack stays untouched. The only ignored files excluded are under the root build folders `target/`, `build/` and `node_modules/`. Tracked and ordinary untracked files there stay covered. Symlinks, special files, unsupported index modes, ambiguous indexes, unsafe names or contents and oversized inputs stop parking.

The registration records the expected object IDs before publishing `refs/tico/session-wip/<id>` with create-only semantics. Before moving the directory, parking checks the snapshot and directory and registration identities again. The move uses a fresh private slot. Only that invocation removes the original slot after matching its directory identity. A restart with the original still in place keeps it. With the original absent, recovery checks the branch, private ref and any stale Git registration and index before rebuilding the checkout. It does not sweep abandoned slots. This may leave extra files after a crash, including partially cleaned directories.

A fresh restore uses a checkout without populated files, writes working and loose files without forced overwrites, installs the staged tree and compares the reconstructed snapshot. A conflicting replacement keeps its files. A different saved version moves to `refs/tico/session-recovery/<id>` for manual recovery without replay on later opens. Occupied recovery refs are never replaced. No session ref is pushed.

## Evidence

Hosted targets are `cargo test --locked --test parking` and `cargo test --locked --lib jobs::worktrees::session::tests`. All seven passed at [7d84b67](https://github.com/ticoteam/runner-rust/actions/runs/52315989421).

| Reference lines | Synthetic test | Behavior covered |
| --- | --- | --- |
| 922–1070 | `cap_skips_active_tasks_and_preserves_both_versions_and_the_user_stash` | Full capacity, oldest idle choice, staged deletion, two versions of a new file, tracked edit, loose and ignored drafts, ignored build output, untouched stash and retired ref |
| 1071–1138 | `moved_session_needs_age_assignment_and_open_file_evidence` | Recent work, assignment, sharing and held file gates, restored local tip and draft |
| 1139–1254 | `interrupted_parking_preserves_live_edits_or_restores_a_missing_tree` | Interruption before and after rename, partial removal, no sweep of a changed slot |
| 1255–1302 | `replacement_is_never_overwritten_and_recovery_does_not_replay` | Conflicting draft, recovery ref, subsequent open |
| 1139–1165, 1303–1354 | `low_space_blocks_only_creation_and_empty_directories_do_not_count` | Unowned sibling preserved, empty destination, 4 GiB refusal and 5 GiB admission |
| 1355–1437 | `pruning_keeps_local_commits_edits_detached_heads_and_ignored_drafts` | Local-only history, dirty and detached worktrees, ignored draft and build-only removal with recreation |
| 1438–1495 | `task_lane_holds_its_checkout_and_rejects_mismatched_identity` | Real checkout locks, automatic task placement, identity mismatch, personal copy source and capacity after release |

Remaining gaps include upstream tracking configuration and its loss at lines 1496–1542, replaying a main-lane claim during a blocked Git step, automatic catch-up on reopening a parked session, recovery across machines and safe reclamation of interrupted parking slots. The fixtures simulate interruption boundaries without killing a process. No proof covers power loss, concurrent external edits, platform-specific behavior or exact metadata beyond Git file modes. Parking requires Unix directory identities. The cap applies to a sealed repository, so different bot aliases sharing one repository do not have independent capacities.

## UTC record

One delegated contributor and no nested agents. Exact start time unknown. At 2026-12-28 14:23 UTC the design selected private Git indexes and a persistent registration. At 14:29 UTC the code and seven targeted cases were handed off for hosted verification. First compile, test outcomes, waits, usage and aggregate timings belong in the coordinated run record and are unknown here.
