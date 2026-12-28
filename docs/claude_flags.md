# Claude flags by installed version

Assignment 177 covers launch arguments and the version cache in the pinned [hosts/claude.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs). The code is in [flags.rs](../src/providers/claude/flags.rs), with small changes to the [adapter](../src/providers/claude.rs).

Nothing has been compiled or tested yet. Hosted verification is pending. The managed driver does not use the cache yet.

## Behavior

Claude Code refuses a whole command over one unknown option. Only its own `X.Y.Z (Claude Code)` line enables these features:

| Feature | First release | Below it or unknown |
| --- | --- | --- |
| `--effort` | 2.1.38 | Omitted, so Claude uses its default |
| `--name` | 2.1.76 | Omitted, so Claude titles the session itself |
| `--thinking-display summarized` | 2.1.94 | Omitted |
| Steering | 2.1.296 | Nothing is written, and the driver keeps the message for the next turn |

- **Model.** Never gated here. Blank, `default` and `gpt-` names are omitted. An unsupported model is refused by Claude, and [existing guidance](claude_errors.md) explains the update.
- **Title.** New and forked sessions are named `Tico <bot>`. A resumed session keeps its name. The task title is never used, because other users can read a command line.
- **Cache.** Version output is stored by full command, along with the executable's real path, device, inode, size and times. A match needs no new reading. An update or rollback at the same path causes one new reading at launch.
- **Reading order.** The file is identified before its version is read, so a file replaced during the reading cannot keep the old version.
- **Failures.** A failed probe keeps the earlier record. A failed reading at launch is remembered as unknown until the file changes or a probe succeeds.
- **Time limit.** A reading may take 20 seconds.

## Decisions

- The version comes from `synthetic_integrations.claude_version`, which refusal guidance already used. If that field is absent, the fixture fields `supports_effort` and `thinking_display` apply as before, steering is on and no title is sent. This leaves the strict replay inputs unchanged. If the field is present but unknown, every gated feature is off.
- The cache takes its search path from the caller and never reads the host's `PATH`.
- The caller supplies the version reading as a future. This code starts no process.
- The cache belongs to its caller. The pin uses one global map.

## Case mapping

Run `cargo test --locked --test claude_flags` on a trusted GitHub-hosted revision. All outcomes are pending.

| Rewrite test | Pinned test |
| --- | --- |
| `model_and_effort_follow_the_installed_release` | `a_bots_model_and_effort_reach_a_claude_code_that_has_the_flag` |
| `model_and_effort_values_are_normalized` | `flags_follow_the_python_host` |
| `thinking_summaries_need_a_release_with_the_flag` | `thinking_summaries_are_asked_for_with_the_flag_print_mode_reads` |
| `only_new_and_forked_sessions_are_titled_with_the_bot_name` | `a_new_session_is_named_so_claude_code_asks_for_no_title` |
| `steering_needs_a_known_release_and_a_refusal_writes_nothing` | `a_bare_or_wrapped_version_leaves_steering_and_goals_off` |
| `launches_reuse_the_probed_version_without_another_reading` | `a_turn_starts_with_the_features_the_probe_noted_and_a_new_version_is_read_once` |
| `a_rollback_at_the_same_path_is_read_before_the_next_launch` | `a_claude_code_rolled_back_at_the_same_path_is_read_again_before_a_turn` |
| `a_slow_version_counts_until_twenty_seconds` | `a_claude_code_slow_to_answer_its_version_is_still_read` |

Three of these are partial matches:

- `flags_follow_the_python_host` also checks token totals, which are not covered here.
- `a_bare_or_wrapped_version_leaves_steering_and_goals_off` also checks goal support, which is not covered here.
- `a_claude_code_slow_to_answer_its_version_is_still_read` runs a slow script. The rewrite test uses a paused clock.

These tests have no direct pinned counterpart:

| Rewrite test | Checks |
| --- | --- |
| `a_title_is_dropped_once_the_session_exists_and_returns_for_its_replacement` | Titles after the first launch and after a missing session is replaced |
| `a_full_command_keeps_the_reference_flag_order` | Every argument of a forked launch |
| `an_absent_version_keeps_the_fixture_capabilities` | Absent and unknown versions |
| `a_file_replaced_during_its_probe_never_keeps_the_old_version` | Replacement during a reading |
| `a_failed_probe_keeps_the_record_and_a_failed_launch_reading_is_not_repeated` | Failed readings and output on stderr |

## Integration

1. Create one cache with `Adapter::claude_versions(search_path)`. To name its type in a struct, add `pub use claude::flags as claude_flags;` to `src/providers.rs`.
2. Have readiness call `probe(command, reading)` for each fresh reading.
3. Before each Claude launch, call `launch(command, read)`. Put the result in `settings["synthetic_integrations"]["claude_version"]` before the kept-process comparison, so a changed version is part of it.
4. Copy the attempt's bot name to `settings["bot"]`. Without it no title is sent.
5. Add the case mappings to `scripts/coverage.py`.

## Limits

- No Claude process ran, so the minimum releases are facts from the pin and were not checked against real releases.
- Until the driver supplies a version and bot name, managed launches keep the fixture behavior.
- The pin also gates native goals at 2.1.212. That code is outside this assignment and remains ungated here.
- The pin does not ask the hub for follow-ups when steering is off. Here the driver may fetch one, have it refused and carry it to the next turn.
- Two launches that miss the cache together each take a reading, as in the pin.
- A launcher is identified by its own file. Claude can change behind it without a new reading at launch, as in the pin.
- No SQLite values are used. No production removal is proposed.

## Work record

One delegated agent, with no nested agents. The start time was not recorded. Reading was in progress at 2026-12-28 19:00 UTC, and the source was written by 19:02 UTC. Tests and this page followed. First compile, test results, model time, token use and cost are unknown.
