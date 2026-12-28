# Missing checkout instructions and task upstreams

Assignment 138 compares [gittests.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs), [fetchrepo.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/fetchrepo.rs) and [sessions.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/sessions.rs) at `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`. All examples use a disposable jobs directory and file-only Git with synthetic identities.

## Contract

The fixture's `Jobs::worktree` accepts `heal` for fast-forward recovery and `repair` to permit replacement as well. Either can clone an absent base from a seeded local source. A private managed turn opts into repair before placement with `config.repair_checkout = true`. Many synthetic code repositories have no bot instructions, so applying this to every repository would interrupt ordinary turns. The pin initiates recovery during readiness. This path runs on placement or explicit maintenance and holds the repository lock through the local fetch. A busy maintenance attempt fails before fetching.

Repair accepts the preferred AGENTS.md or the legacy AGENT.md. It checks the incoming file mode and size before attempting a fast-forward. A changed index or tracked edit prevents merging. Git checks collisions with ignored and untracked files. The replacement path verifies a complete clone against the original configuration seal and incoming revision. It checks worktree registrations again immediately before the exchange. Linux and macOS use their atomic directory exchange operations. An unavailable exchange leaves the base in place. The old checkout survives in a unique sibling named in the result's `kept` field. No existing sibling is reused or swept. Parked session archives, pending file publication, unresolved operations and unreadable registrations also block replacement.

For a new private task, only the sealed main branch with its origin/main ref can start a new session. An existing session retains its own branch when the base loses tracking. An absent upstream on a new task gives placement the base under an exclusive repository lock with a warning. Automatic memory publication is disabled in this fallback. The direct session operation reports the missing upstream. Changed repository configuration fails verification before fallback.

## Evidence requested

All rows await coordinated hosted verification at handoff. Cases are in `tests/checkout_repair.rs` except the placement test in `src/jobs/worktrees/turn.rs`.

| Pinned Git test | Independent case and scope |
| --- | --- |
| `a_checkout_that_lost_its_agent_file_fast_forwards_to_github_when_github_has_it_again` and `healing_never_overwrites_an_ignored_local_file_that_github_now_tracks` | `healed_tip_restores_instructions_without_overwriting_ignored_work` checks the refused merge, unchanged tip, recovered legacy file, unrelated draft and repeat call. |
| `a_checkout_with_an_unpushed_commit_is_left_alone_and_still_reports_the_problem` and `a_checkout_that_cannot_fast_forward_is_cloned_again_and_the_old_copy_kept` | `replacement_keeps_the_local_commit_index_and_working_files` first refuses the heal, then checks the retained commit, staged and working versions, loose file, fresh tip and seal. |
| `a_checkout_is_not_replaced_when_githubs_copy_has_no_instructions_either` | `absent_source_instructions_do_not_move_or_advance_the_base` checks that the existing directory is the only one left. |
| `a_checkout_with_a_live_task_worktree_is_not_replaced` and `a_relative_task_worktree_also_keeps_the_checkout_in_place` | `absolute_and_relative_task_links_hold_the_base_until_the_tree_is_gone` keeps a reachable task commit through both refusals and accepts a stale registration after removal. |
| `an_existing_task_worktree_survives_a_base_checkout_without_an_upstream`, `a_task_without_an_upstream_reports_that_before_a_leftover_path` and `an_upstream_the_bot_set_but_never_fetched_is_no_upstream_not_an_unreadable_one` | `existing_session_survives_while_a_new_task_gets_no_upstream_before_leftovers` uses an untracked branch, a missing remote ref and a changed remote. The missing ref is simulated by deleting the tracking ref on a sealed fixture. |
| `a_checkout_held_by_a_turn_is_not_healed_until_the_turn_lets_go` | `private_placement_recovers_instructions_and_excludes_maintenance` checks actual lock contention, managed recovery of AGENTS.md and both new-task fallbacks. |
| Extra protection for this rewrite's parked session refs | `a_parked_session_keeps_its_archive_and_restores_after_refusal` restores a loose file after blocked replacement. |

## Remaining gaps

- `fetching_a_bots_repository_clones_it_and_leaves_no_half_clone` has coverage for successful initial cloning only here. Restart cleanup of a named partial clone, an empty remote and crash or power-loss injection remain open.
- `a_missing_agent_file_inside_the_retry_window_answers_from_the_cache_without_git` and `a_slow_repository_download_goes_on_beside_the_heartbeat` remain open. There is no readiness retry cache or download queue in this change. No live GitHub, alternate remote configuration, credentials, ownership changes or installation access were exercised.
- The repair lock coordinates fixture callers. Concurrent outside writers, exceptional storage errors, forced source rewrites, non-UTF-8 registrations and unsupported filesystem exchange operations remain unproved. Worktree paths outside the fixture are refused. Pending publication and invalid registration guards have no dedicated case here. No production removal is proposed.

## Work record

One delegated contributor began around 17:16 UTC on 2026-12-28. Design review identified the separate heal and replacement contracts by 17:17 UTC. Source changes and fixture cases were ready by 17:26 UTC. Handoff was around 17:27 UTC. No nested agents or local validation. The coordinator owns hosted formatting, compilation, tests, retries and result links. First successful compile and turn, elapsed model time, waits, cache reads and writes, uncached input, output tokens and actual cost are unknown for this slice.
