# Codex standing instructions, skill roots and refused releases

Assignment 172 ran from 18:43 to about 18:50 UTC on 2026-12-28. One delegated agent wrote the adapter change, tests and this note. There were no further delegates. Nothing was built, formatted, linted or run locally. First compilation, CI wait, model time, token and cache breakdown, and cost are unknown at handoff. Every test below awaits a standard GitHub-hosted runner.

## Behavior

The [pinned Codex host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs#L2370-L2450) sends standing lines in the `additionalContext` of `turn/start`. Codex 0.171 and later keep those entries through a compaction. The [new module](../src/providers/codex/context.rs) covers three decisions made from the `initialize` reply.

**Standing lines.** `Adapter::begin_codex(prompt, standing)` takes the complete prompt and the lines it opens with. The release is unknown when a cold process starts, so the adapter waits for the user agent before dividing the prompt. A release that keeps context gets the lines as entries and the rest as text. Any other release, or one without a readable version, gets the complete prompt. Each entry has kind `application` and at most 4,000 UTF-8 bytes, because Codex cuts longer values silently. Entries end after a blank line, else a line, else a character. Joined in key order they equal the original lines exactly.

**Cache.** Follow-up input and capacity retries on the session repeat the entries. The next `begin_codex` replaces or clears them. A new process discards the earlier negotiation and keeps the lines, so an older replacement never receives them as context. Opening a resident call clears them.

**Refused releases.** `broken_versions` in the synthetic settings holds the manifest's `[version] broken` list. The existing manifest reader parses it. A listed release fails the turn before `initialized`, skill registration or a thread request, then asks for the process to be closed and terminated. The refusal is never marked as a quota or login failure. Later frames from that process are ignored. An unreadable version is allowed. An unreadable list is refused.

**Managed skills.** Skill roots still go only through `skills/extraRoots/set`, before the thread or the next input. That code is unchanged. The new tests check it together with context negotiation.

## Decisions

- The standing lines must be an exact prefix of the prompt. If they are not, or the remainder is empty or begins with `/`, the whole prompt stays in the text. Nothing can be lost or become a command.
- `begin` is unchanged for callers which never supply standing lines. Its frames are the same whatever release answers, so recorded provider replays are unaffected.
- A prompt rendered for a replacement session is divided again. If its opening lines differ, the entries are removed and the text carries everything.
- No SQLite value is read or written here, so the integer conversion rule does not arise.

## Evidence

Integration tests are in [codex_context.rs](../tests/codex_context.rs) and run with `cargo test --test codex_context`. The last two rows are in [frames.rs](../src/providers/codex/frames.rs) and run with `cargo test --lib providers::codex::frames`.

| New test | Exact pinned test |
| --- | --- |
| `only_a_retaining_release_takes_instructions_out_of_the_prompt` | `standing_lines_go_to_codex_as_additional_context_in_entries_it_does_not_cut` |
| `entries_end_at_a_paragraph_then_a_line_then_a_character` | `standing_lines_go_to_codex_as_additional_context_in_entries_it_does_not_cut` |
| `cached_instructions_follow_the_attempt_and_the_running_release` | `cached_instructions_go_only_to_a_codex_that_takes_them_now` |
| `text_is_never_lost_or_turned_into_a_command` | None. Additional check |
| `plain_turns_keep_the_recorded_frames_on_every_release` | None. Replay guard |
| `a_capacity_retry_repeats_instructions_without_repeating_input` | None. Additional check |
| `managed_skills_and_instructions_are_negotiated_separately` | `the_app_server_gets_the_turns_skill_root_once_and_a_refusal_still_runs_the_turn` |
| `a_broken_release_is_refused_before_a_session_opens` | `a_known_broken_codex_is_refused_when_its_session_opens` |
| `only_a_listed_release_or_an_invalid_list_is_refused` | `a_known_broken_codex_is_refused_when_its_session_opens` |
| `a_replacement_session_divides_the_prompt_rendered_for_it` | None. Additional check |
| `a_new_skill_folder_and_new_instructions_reach_a_warm_process` | `a_turns_own_company_skills_folder_keeps_the_app_server_and_is_given_to_it` |

## Managed integration

The managed Codex start separates standing guidance from editable facts when the release supports additional context. The supervisor supplies the release exclusions. See the managed case in tests/runner.rs.

## Remaining gaps

- `a_codex_turn_sends_its_standing_lines_as_additional_context` and `standing_lines_leave_editable_data_in_the_turn_text` need hooks 1 to 4 and 7, plus a managed test. Neither is claimed here.
- The adapter asks for a refused process to be terminated. These tests do not observe a real child exit. The managed driver stops on the refusal and relies on dropping the worker to kill the child.
- A required continuation reports an unavailable thread before it reaches hook 5, so its refusal reason stays hidden. A refusal during maintenance compaction starts one replacement process, which is then refused as well.
- A parked process is not checked again when the list changes. The pin checks only at start too.
- If a warm process refuses to replace skill roots it already holds, the turn fails. The pin logs the refusal and continues. This earlier choice avoids exposing stale skills and remains a difference.
- The 0.171 threshold, the byte limit and retention through compaction come from the pinned source. No real Codex was run to confirm them.
