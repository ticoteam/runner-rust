# Claude failed tool diagnostics

Assignment 135 follows [Claude tool handling](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L3583-L3850), [diagnostic limits](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/run_diagnostics.rs#L28-L89), [retention](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/state.rs#L302-L349) and [upload](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L370-L469) at `c4cf6bd11319fd042c6d2156ad8bdc991ba35327`.

## Behavior

The [adapter](../src/providers/claude.rs) emits the terminal tool event first. Only a failed call adds a diagnostic. A streamed start acquires a description once the input arrives. A background call waits for its notification, which can identify the call by task ID alone. Success, interruption by notification, unknown IDs and duplicate results produce no failure record. A structured launch or interruption belongs to just one result. An individual failed tool need not fail the turn.

The [projection](../src/providers/claude/failures.rs) reads text from string results or text blocks in order. It extracts a signed exit code only from the first result line. A notification uses the summary and has no exit code. Masking precedes clipping. A command uses at most 300 Unicode characters and a result keeps up to 40 lines and 4096 UTF-8 bytes. A partial first line is discarded if another line fits. The public tool event carries neither command nor output tail.

The [managed worker](../src/turn.rs) diverts these diagnostics before sequencing. The [queue](../src/turn/failed_tools.rs) uses its own table in temporary shared state. Up to 20 pending items remain per attempt. An update gets a new signed SQLite revision so a delayed reply cannot remove a replacement. Items over seven days old are excluded and the next save removes them. The hub must advertise `run_diagnostics` to receive `failed_tools` at `attempts/{id}/diagnostics`. A pass reads at most 200 rows for at most ten attempts and gives each request two seconds. Success and permanent client refusals retire the selected revisions. Timeouts, 408, 429 and server errors leave them pending. The ordinary completion and maintenance retry paths share this upload code.

## Evidence pending hosted verification

| Pinned behavior or assertion | Independent test |
| --- | --- |
| `hosts/claude.rs` · `a_failed_bash_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing` | [`pinned_claude_failure_details_follow_the_two_failed_calls`](../tests/failed_tools.rs) reads the pinned failed-tools fixture as data. Checks event order, the useful command suffix, failure text, exit status, file path and masked synthetic labels. Local runs without mounted fixtures skip this body. |
| `hosts/claude.rs` · `a_subagent_a_steer_moved_runs_on_until_it_ends_and_keeps_its_failure` | [`a_steer_moves_only_open_main_agents_and_notifications_end_them_once`](../tests/claude_background.rs) checks both launch orders. [`only_the_terminal_notification_reports_a_background_failure`](../tests/failed_tools.rs) checks a misleading early result, a failed summary and a duplicate notification. |
| `hosts/claude.rs` · `a_call_is_reported_as_the_model_starts_writing_it_and_once_more_only_with_what_its_input_adds`, `a_tool_server_call_carries_no_summary`, `a_skill_call_carries_its_name_and_nothing_else` | [`streamed_edits_keep_only_the_path_and_opaque_calls_keep_no_arguments`](../tests/failed_tools.rs) extends [progress coverage](../tests/claude_progress.rs) into failed results. |
| `run_diagnostics.rs` · `failed_tail`, `failed_tool`, `scrub_failed_tool` | [`whole_values_are_masked_before_character_line_and_byte_bounds`](../tests/failed_tools.rs) exercises literal and URL-encoded markers, clipping within a marker, multiline output, single long lines and multibyte characters. |
| `runner.rs` · `attempt_events`, `upload_stderr` | [`managed_failure_never_takes_a_sequence_and_only_uploads_when_enabled`](../tests/failed_tools.rs) uses the [built-in synthetic child](../src/synthetic.rs), loopback hub, stream capture and SQLite. Checks capability on and off, ordering, successful completion and separation from the event log. |
| `state.rs` · `failed_tool`, `pending_failed_tools`, `failed_tools_sent` | [`pruning_and_old_uploads_cannot_clear_a_replacement`, `transient_refusals_retry_after_reopening_and_permanent_ones_retire`](../src/turn/failed_tools.rs) check age, count, isolation, revision races, reopening the database, three retryable statuses, acceptance and permanent refusal. |

## Limits

The synthetic adapter preserves shell and monitor commands after fixture masking. File calls retain a path in place of serialized edits. Agent prompts, skill arguments, MCP arguments, skill output and MCP output are excluded. This loses detail relative to the pin. The filter uses fixture environment values, the existing ACP credential patterns and common synthetic private labels. It can mask benign labels and cannot identify every sensitive value or encoding. It does not inspect the machine environment, discover refreshed credentials or track secrets lent to previous processes.

The queue is specific to the development runner. Accepted rows are deleted, and duplicate updates refresh their position. The pin keeps an uploaded flag. Storage and delivery errors remain best effort. Full crash schedules, maintenance cancellation, concurrent uploads, voice and compaction diagnostics, native stderr routing and Codex failed-tool details remain outside these checks. No provider command in the fixtures is executed. No installation, enrollment or live account is involved.

## Work record

One delegated contributor began source review by 2026-12-28 17:06:51 UTC and handed off code and tests by 17:12:36 UTC. The coordinator handled shared worker integration and hosted verification. The pinned queue contract expanded the initial adapter work into a separate managed upload. No nested agents, local builds, test runs, formatting or lint were used by the contributor. Exact start, first compile, first working turn, hosted results, retries, model time, waits, costs, cache reads and writes, uncached input and output counts are unknown at handoff.
