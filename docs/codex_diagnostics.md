# Codex failed call diagnostics

Assignment 150 ran on 2026-12-28 UTC. Source review was under way by 17:48:15 and code and tests were written by 17:51:18. One delegated agent worked without further delegation. Nothing was compiled, formatted, linted or run locally, so every result below awaits standard GitHub-hosted CI. The exact start, first compile, first working turn, retries, model time, token categories and cost are unknown at handoff.

The reference is [`hosts/codex.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/codex.rs) and [`run_diagnostics.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/run_diagnostics.rs) at `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`.

## Behavior

The [adapter](../src/providers/codex.rs) emits the ordinary tool event, then one `failed_tool` diagnostic if the finished item failed or has a nonzero exit code. Successful, declined and unfinished calls add nothing. A repeated completion is ignored. The tool event never carries the command or output.

The [projection](../src/providers/codex/failures.rs) selects:

- **Command:** the shell command, the paths of a file change or image, or the arguments of another call. A diff is never kept.
- **Output:** the first nonblank value among aggregated output, error, output, result and content items.
- **Exit code:** the signed `exitCode`, or null.

Masking precedes shortening. A command keeps 1,000 Unicode characters. Output keeps its last 40 lines and at most 4,096 UTF-8 bytes, without a partial first line where another line fits.

A subagent belongs to the parent turn that first named it, and its own subagents inherit that turn. If it fails after that turn ended, the tool event keeps the original turn ID and no diagnostic is charged to the running attempt.

Diagnostics then use the existing [managed queue](../src/turn/failed_tools.rs), described in [Claude failed tool diagnostics](failed_tools.md). No queue or SQLite code changed. The new count query reads an `i64` and converts it with `usize::try_from`.

## Evidence pending hosted verification

All new tests are in [`codex_diagnostics.rs`](../tests/codex_diagnostics.rs).

| New test | Exact pinned test |
| --- | --- |
| `pinned_codex_failure_details_follow_the_two_failed_calls` | `a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing` |
| `only_a_finished_failure_adds_one_diagnostic` | `a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing` |
| `credentials_are_masked_before_character_line_and_byte_bounds` | `a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing` |
| `each_kind_of_call_keeps_its_input_and_its_own_error_text` | `a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing` |
| `a_late_failure_is_not_charged_to_the_next_turn` | `an_earlier_turns_failed_call_is_not_the_next_turns_diagnostic` |
| `a_waiting_turn_does_not_take_over_an_earlier_subagent` | `a_later_turn_waiting_on_an_earlier_turns_subagent_leaves_its_tool_on_the_earlier_turn` |
| `managed_codex_uploads_the_failure_but_not_the_successful_call` | `a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing` |

The first test reads the pinned fixture as data and skips its body locally when fixtures are not mounted. In CI a missing fixture fails. The second to fourth and the last extend the pinned case with new assertions, so their pairing is by behavior. The last one covers a child process, event ingestion, the queue, upload and removal of the accepted row.

## Shared hooks

The managed test now drives two synthetic calls in the Codex child. Only the failure reaches the diagnostic endpoint. The reference Python event projection in `hosts/codex.rs` lines 3307–3314 excludes these diagnostic records. The replay comparator applies the same rule and retains equality for the public events. The pinned failure detail fixture is checked separately.

## Limits

- Masking uses the shared synthetic credential patterns and credential-named fixture environment values of at least eight characters. It can mask harmless long words and cannot recognize every secret or encoding. Refreshed credentials and secrets lent to an earlier process are not tracked.
- A nonzero exit still gives the public status `failed`, and an `interrupted` item has no status of its own. The pin reports the item's stated status in both cases.
- A subagent first named by an earlier turn stays with that turn, even if a later turn gives it new work. Its later failures are not kept, as at the pin.
- Voice turns share the managed diversion but have no failed call test here. Crash schedules, blocked uploads and capability off are covered only by the Claude evidence, where covered at all.
