# Checkout instructions and prompt changes

This extends the [prompt comparison](prompt_parity.md) with local discovery on Unix. The [pinned runner](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src) separates the bot's own instructions from code repository rules. This rewrite uses the existing staged prompt digests. Acceptance saves a change with its conversation cursor. A discarded proposal cannot mark an edit as delivered.

## Decisions and coverage

The following synthetic tests in `tests/checkout_instructions.rs` await the coordinated standard GitHub-hosted Ubuntu x64 run. No local build, formatting, lint or test run was attempted.

| Pinned behavior | Independent implementation and test |
| --- | --- |
| `execute/turn.rs` and `prompt.rs` refresh standing lines when the bot file changes | `editing_bot_and_attached_rules_refreshes_each_independently` changes one byte in each file on separate turns. The bot digest affects only standing guidance. The task stays short. Repository rules return on edit and after removal followed by reappearance. The test checks restore text and the synthetic continuity database. |
| `execute/turn.rs` records rules for a completed thread | `rejected_delivery_never_acknowledges_an_edit` rejects an edited turn, then accepts a retry and checks the subsequent short prompt. |
| `instructions.rs` prefers AGENTS.md and recognizes AGENT.md. `regular_file.rs` bounds the bot file | `missing_unsafe_and_oversize_bot_files_cannot_establish_equality` exercises absence, both names, the 1 MiB limit and one byte over, and an instruction symlink. Unknown content forces the full standing guidance. Only the name and digest enter the transient assignment. |
| `sessions.rs` collects AGENTS.md or CLAUDE.md once per attached directory | `attached_files_share_one_byte_budget_and_prefer_agents` checks priority, duplicate suppression, repository and directory labels, a shared 16 KiB raw byte limit, a split UTF-8 character and the truncation notice. Labels and notices are outside the byte limit. |
| `sessions.rs` limits attached directories to the workspace. Page turns use separate space | `attachments_stay_inside_the_synthetic_workspace` covers absolute paths, traversal, linked ancestors, symlinks, hard links, the reserved bot directory, mismatched task IDs, page turns and personal and entity isolation. |
| `sessions.rs` separates shared identity from turn-specific sync problems. `prompt.rs` identifies harnesses that load instructions | `shared_identity_and_sync_warnings_have_different_lifetimes` checks branch identity, shared memory guidance, repeated warnings, stateless guidance and an explicit read request for Antigravity. |

## Boundaries and open work

- Discovery starts from the temporary store's managed jobs workspace and a placement-selected directory. It does not search other installations, persistent bot spaces or provider homes. Personal copies and disposable scratch spaces receive no discovered rules. The runner reads under directory descriptors and refuses symlinks, special files and multiply linked files. This excludes in-tree symlinks that the pinned attached-rule reader accepts. Non-Unix discovery is unsupported.
- The synthetic claim supplies the attached worktrees. At most 64 links, 32 path components per directory and 200 bytes per label are accepted. The existing safe worktree path checks apply. The reader rejects hidden components and mismatched explicit task IDs. It does not independently authenticate claim ownership or check attached Git registrations. Hard-link and path tests do not prove behavior under concurrent file mutation or renames.
- The renderer uses its existing conservative fallback when context is unknown, usage is high or compaction detection is unavailable. It can resend unchanged repository rules in those cases. It has independent wording. A bot file edit invalidates standing guidance, but a harness rereading the file mid-session is unproved. The tests use staged plans and the renderer directly. Provider delivery after placement and simultaneous provider fallback and edits still need end-to-end evidence.
- This reader performs no file migration, standing-section rewrite, Git operation or state archive. Legacy name discovery remains available. Automatic migration, task checkout branch guidance, shared sync remediation and exact prompt snapshots remain partial or open.

## Work record

One delegated contributor started around 14:05 UTC on 2026-12-28. The source comparison led to separate bot and repository invalidation at 14:06 UTC. The reader was in place at 14:08 UTC and the tests at 14:09 UTC. Handoff was around 14:10 UTC. No nested agents, external accounts or deployments. The coordinator records hosted compile and test results, revisions and retries. Model time, waits, token categories and cost are unknown.

The six tests passed on [9ccdef4 x64](https://github.com/ticoteam/runner-rust/actions/runs/52312134902) and [Linux and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52312134731).
