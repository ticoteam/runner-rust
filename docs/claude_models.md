# Claude models by version and account

Assignment 145 covers the model fields of the Claude runtime row in the pinned [readiness.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/readiness.rs), [hosts/claude.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs) and [hosts/claude/listed.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude/listed.rs). The code is in [models/claude.rs](../src/providers/models/claude.rs), a child of [models.rs](../src/providers/models.rs).

Integrated for hosted verification. No installed program is involved.

## What was missing

`listed_models` could already normalize an injected Claude reply, but nothing decided when to ask, which replies count or which hub may receive the list. The `models` field, filtered by the installed release, did not exist.

## Decisions

- **Named models.** Sixteen ids each have a minimum release. A known version removes the models it cannot run. An empty, failed or wrapper version removes none, because the turn's own refusal explains the update.
- **Version line.** Only a number followed by `(Claude Code)` counts. Readiness keeps the first line, up to 100 characters, and reads stderr when stdout is blank. A wrapper banner on the first line therefore leaves the version unknown, as in the reference.
- **Account list.** The first `control_response` with the expected request id counts, and only with exit code 0. A nonzero exit, timeout, empty list or list over 100 models is no answer.
- **No version filter on the account list.** Claude Code supplied it, so its models stand even when they are not named here.
- **When to ask.** Once an hour per executable, login and version line. A failure keeps the last list for that same key and also waits an hour. Sign-out forgets every list for the login. Other unready states withhold the list without forgetting it.
- **When not to ask.** A signed-out login, an app key that signs turns in, a managed computer or a missing executable.
- **Hub support.** `readiness_listed_models` allows lists. A list with any `legacy` model also needs `readiness_listed_legacy`, otherwise the whole list is withheld. This applies to every provider's row. An unanswered feature request keeps the last answer.
- **One table.** The catalog's separate list of undated ids is gone. It now uses the named model table.

The ids and minimum releases are data from the pinned reference. It credits [T3 Code's model manifest](https://github.com/pingdotgg/t3code) at b3b67b31860d (MIT, Copyright (c) 2026 T3 Tools Inc.) for all rows except Opus 5.6 and Sonnet 5.6. They were not checked against real Claude Code releases. The implementation and tests are new.

## Case mapping

Run `cargo test --locked --test claude_models` on a trusted GitHub-hosted revision. All outcomes are pending.

| New test | Pinned test | Checks |
| --- | --- | --- |
| `each_named_model_appears_at_its_first_release` | `a_computer_reports_the_claude_models_its_claude_code_can_run` | The release before and at all ten boundaries, numeric order, newer and older minor or major versions |
| `unknown_and_wrapper_versions_hide_no_model` | Last assertions of `a_computer_reports_the_claude_models_its_claude_code_can_run` | Empty, bare and wrapper versions |
| `only_the_cli_line_supplies_a_release` | `only_claude_codes_own_version_line_counts` | Suffixes, case, wrapper lines and numeric overflow |
| `version_output_is_one_bounded_line_and_a_failed_probe_is_unknown` | Part of `a_claude_code_slow_to_answer_its_version_still_reports_it` | Line choice, length, failure and a missing executable. The slow start is not covered |
| `initialize_rows_use_real_ids_supported_efforts_and_first_names` | `the_initialize_answer_lists_each_model_once_by_its_real_id` | Aliases, dated ids, efforts, names and invalid ids |
| `a_current_alias_clears_the_legacy_mark` | `an_alias_off_the_overflow_list_makes_its_model_current` | Merged rows and the first name |
| `empty_and_oversized_lists_are_no_answer` | `an_answer_without_models_or_past_the_cap_lists_none` | 0, 100 and 101 models |
| `only_the_first_matching_reply_with_a_clean_exit_counts` | Part of `the_request_alone_reads_the_list_and_claude_code_exits` | Noise, other request ids, late replies, failure and timeout. Arguments and input are not covered |
| `a_login_is_asked_hourly_and_a_failure_keeps_its_last_list` | Part of `a_signed_in_claude_codes_initialize_answer_is_the_claude_rows_models` | Both sides of the hour, plus retention after failure |
| `executables_logins_and_versions_have_separate_lists` | No direct pinned test | Each part of the key and a failed first ask |
| `sign_out_forgets_the_list_and_other_states_withhold_it` | Part of `a_signed_in_claude_codes_initialize_answer_is_the_claude_rows_models` | Sign-in states, app key, sign-out and another login |
| `a_managed_computer_is_not_asked` | `a_computer_that_manages_claude_code_is_not_asked` | The fixture flag and the next hour. Managed file detection is not covered |
| `hubs_receive_only_the_list_fields_they_accept` | `a_list_with_a_legacy_model_goes_only_to_a_server_that_takes_legacy` | Feature combinations, a failed request and rollback |
| `a_probe_must_be_marked_synthetic` | No direct pinned test | Development guard |

## Integration

The synthetic registry accepts an optional map at `integrations.accounts.claude_models`. An empty key selects the operator. Profile names select isolated logins and `plan:<id>` selects a subscription. Each entry carries a synthetic probe and an optional reply. No command or account data is read from the host.

The [registry](../src/accounts/discovery.rs) refreshes the per-login list before the assignment snapshot. A changed identity or sign-out invalidates its cache. The [supervisor](../src/supervisor.rs) applies the latest accepted feature flags to the runtime rows. In [the managed test](../tests/runner.rs) a current and a legacy model travel together only when both flags are present. A fourth run uses a signed-out account with both flags.

## Limits

- No process is started. The `initialize` request, its arguments, the empty working directory, process group cleanup and the 20-second limit are not implemented. A fixture's missing exit code stands for a timeout.
- Managed computers, app keys and sign-in come from fixture flags. No settings files or environment variables are read.
- `Discovery` stays in memory, so a restart asks again. Lists for old versions remain until sign-out, as in the reference.
- No SQLite values are used here.
- No production removal is proposed.

## Timing

One contributor, no child agents. Work started at 2026-12-28 17:34 UTC. Source and tests were written by 17:36 UTC, and this page followed. First compile, test results, model time, token use and cost are unknown to this contributor.
