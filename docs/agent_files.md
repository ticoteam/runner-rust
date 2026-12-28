# Moving AGENT.md to AGENTS.md

Assignment 180 adds the one-time move that the [pinned runner](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src) makes before a turn in `instructions.rs`. The code is in [migration.rs](../src/host_readiness/checkout/migration.rs) and [steps.rs](../src/host_readiness/checkout/migration/steps.rs). It is a separate implementation with its own wording, tests and commit subject.

Nothing has been compiled, formatted or run yet. The turn does not call the move yet either. See [integration](#integration).

## Behavior

`migrate(root, directory, stateless)` works on one checkout inside a private temporary root and makes at most one local commit. `publish(root, directory)` sends that commit to a local origin. Readiness reporting calls neither.

- **Old file.** AGENT.md becomes AGENTS.md. If both exist, the old text comes first and the other text follows it. A one-line pointer to AGENT.md is dropped.
- **Links.** AGENTS.md and CLAUDE.md links to AGENT.md are replaced or removed when AGENT.md is a regular file. A CLAUDE.md pointer also goes. Any other link is left alone.
- **Managed section.** The existing `services::instructions` text is added once or replaced in place. Text around it stays.
- **Status note.** state.md moves to memory/archive/state.md, after any earlier note. Known template steps that would recreate it are reworded. Other mentions stay.
- **Commit.** Only the affected names are committed, including an existing uncommitted edit to them. Other staged work stays staged.
- **Publication.** The branch must track the same name on origin and have only the migration commit waiting. The origin must be a plain path inside the same temporary root. A rejected push leaves the commit local.

## Decisions

- All files are read and checked before the first write. If a later step fails or the caller stops waiting, the original files and links are put back.
- New copies are written before old names are removed. After a crash, the next call recognizes text that was already moved and does not repeat it.
- The move refuses partially staged names, unfinished Git operations, a detached HEAD, files with another hard link, text that is not UTF-8 and instructions over 100,000 bytes. The pinned code has no matching checks for most of these.
- A checkout with neither instruction file is left alone. The pinned code writes a file with only the managed section, which would make a missing repository look ready.
- Hooks, signing, user settings and network transports are off for these Git commands.

## Tests

The first 9 rows cover pinned tests. The unit test is in `steps.rs` and all others are in [tests/agent_files.rs](../tests/agent_files.rs). Pinned tests are in `gittests.rs` unless a file is named.

| Rewrite test | Pinned test |
| --- | --- |
| `existing_instruction_files_fold_into_one` | `a_repository_with_agents_md_beside_agent_md_is_still_brought_over` |
| `legacy_repository_moves_in_one_published_commit` | `an_old_bot_repository_is_brought_to_agents_md_in_one_pushed_commit` |
| `retired_status_steps_change_before_and_after_the_move` | `the_old_templates_state_md_steps_go_in_the_move_and_the_bots_own_lines_stay` |
| `template_links_become_one_regular_file` | `a_template_repository_with_links_to_agent_md_gets_one_agents_md_file` |
| `template_phrases_change_once_and_other_mentions_stay` | `the_old_templates_state_md_steps_are_rewritten_and_own_lines_kept` (`instructions.rs`) |
| `managed_section_is_replaced_in_place` | `the_section_is_added_once_and_replaced_in_place` (`instructions.rs`) |
| `managed_section_is_replaced_in_place` | `refreshing_the_instruction_file_replaces_the_old_reply_limit` (`instructions.rs`, replacement only) |
| `unrelated_links_are_neither_read_nor_replaced` | `links_are_never_followed_for_a_write_or_a_read` (`bot_files.rs`) |
| `only_checkouts_in_the_temporary_root_are_changed` | `only_a_git_checkout_is_a_checkout` (`bot_files.rs`) |
| `readiness_reports_the_old_name_without_moving_it` | none |
| `refused_and_failed_commits_restore_every_file` | none |
| `interrupted_move_finishes_without_repeating_text` | none |
| `publication_refuses_other_work_and_other_destinations` | none |

## Managed integration

The private base or session checkout is eligible before a turn, excluding personal, shared, registered project and memory-pass placements. The base uses the guarded memory publisher and retries a sole pending migration commit. Session work goes through its ordinary finish path. Catalog refresh recognizes the exact generated suffix and preserves edits that it cannot reproduce.

## Limits

- The managed section uses the shorter text in `services.rs`, not the full pinned guidance. Prompts still send standing guidance too, so it can appear twice.
- Files are accessed as the runner's own user. The pinned separate bot user is not reproduced.
- Restoring files after an error is best effort and can leave empty memory folders. A power loss can leave an uncommitted move for the next call. The tests recreate one such stop, not every one.
- Concurrent edits are excluded only by the caller's checkout lock. Rebase after a rejected push belongs to the existing session and memory code.
- Repository filters and hooks in the receiving repository are trusted fixture content.
- Tests are for Unix. There are no SQLite values in this change.

## Work record

One delegated contributor started at 18:59 UTC on 2026-12-28 and finished writing at 19:06 UTC. There were no nested agents or local builds, tests, lint or formatting. The coordinator records hosted revisions, results and retries. Token use, model time and cost are unknown to this contributor.
