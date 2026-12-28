# Late edits during task checkout removal

Assignment 88 began on 2026-12-28 at 15:02 UTC. One delegated agent prepared the code and three tests by 15:05 UTC. Hosted results are below. No local build, lint, formatting or test run was performed. Usage and cost are unknown.

The [pinned task cleanup](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/worktrees.rs#L3346-L3378) rechecks task closure, preserves selected ignored files and asks Git to remove the worktree. The independent [task removal path](../src/jobs/worktrees.rs) adds a content check after the decision to clean up. Git status can hide an edit when the index marks a file as unchanged.

The runner lists the saved commit's tracked files and compares their blob IDs to hashes of the current bytes, without filters or index shortcuts. It checks up to 64 paths per Git process and refuses missing, unsupported or unreadable entries. A mismatch leaves the checkout registered and ready. The usual HEAD, status and ignored-file checks still run after a successful comparison. Git removes eligible worktrees without force.

## Disposable Git cases

The [unit tests](../src/jobs/worktrees/late.rs) use a sealed local fixture with a linked worktree. A private callback at the start of the final checks rewrites a tracked note in place. The callback verifies the replacement length and restores and reads back a fixed older modification time. Production passes a no-op and exposes no callback through job inputs.

| Test | Required observation |
| --- | --- |
| `closed_task_keeps_equal_length_late_edit_with_restored_mtime` | The byte check refuses removal. The exact edited bytes, registration, original HEAD and persisted ready marker survive. |
| `release_keeps_late_edit_hidden_from_git_status` | The same evidence survives open-task release with `--assume-unchanged`. Git status still reports a clean checkout after the edit. |
| `clean_eligible_checkout_and_registration_are_removed` | Normal closed-task removal deletes the directory and Git registration and records the removed state. |

These cases cover a write completed before the final check. A writer racing a file already read or changing it during Git removal remains unproved. A raw comparison may conservatively keep a clean checkout with line-ending or attribute transformations. The cost of reading all tracked bytes has not been measured. Session parking, missing registrations and simulated [disk pressure cleanup](disk_cleanup.md) have separate paths.

At fff8bce the [hosted x64 suite](https://github.com/ticoteam/runner-rust/actions/runs/52321809416) passed, including these cases. [Linux and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52321809249) passed their platform suites. Linux-only cases do not run on macOS.
