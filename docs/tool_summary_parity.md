# Tool summaries and read-only commands

Assignment 140 ran from 17:27 to approximately 17:36 UTC on 2026-12-28 with one delegated agent and no further delegation. The code and [14 synthetic tests](../tests/tool_summary_parity.rs) were written by inspection. Nothing was compiled, formatted, linted or run locally, so every result awaits standard GitHub-hosted CI. Separate model time, token categories and cost are unknown.

## Behavior

The reference is [`hosts/mod.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/mod.rs#L470-L1062) at the pin. The earlier version here split commands on punctuation after deleting quotes. It could show text from a quoted argument, comment or heredoc as a program, labelled setup commands as unreadable and accepted some options that write.

[`shell.rs`](../src/providers/tools/shell.rs) is a new lexer that produces runs, words, redirections and operators in one pass. The three labels use that structure:

- A summary names a known `tico` or `hub` command path anywhere in the line, otherwise the first program after setup such as `cd` or `export`. A program must be written plainly. Quoting, expansion or a leading redirection gives an empty summary. Only the line before a heredoc is considered.
- [`reads.rs`](../src/providers/tools/reads.rs) accepts a line only if every run reads. Anything not understood in full counts as a write.
- [`actions.rs`](../src/providers/tools/actions.rs) matches fixed phrases in the source, its unquoted words and each nested `sh -c` script. A mention inside an argument still counts, as at the pin.

[`commands.txt`](../src/providers/tools/commands.txt) lists 1,073 public command paths, 270 of them read-only. This is interface data condensed from the pin's generated `hub_paths.rs` under Apache-2.0, not independently derived. It must be regenerated if the reference revision changes.

## Evidence map

The names at right are in `hosts/mod.rs` at the pin.

| New test | Pinned test and scope |
| --- | --- |
| `compound_reads_need_every_part_to_read` | `a_shell_line_reads_only_when_every_run_of_it_reads`, `page_link_hub_paths_are_write_commands` |
| `shell_syntax_that_can_write_or_run_is_never_a_read` | Syntax cases of `a_shell_line_reads_only_when_every_run_of_it_reads` |
| `options_that_write_or_run_are_refused` | Option cases of `a_shell_line_reads_only_when_every_run_of_it_reads` |
| `both_cli_names_have_the_same_labels` | `tico_and_its_old_name_hub_read_the_same` |
| `outside_actions_survive_quotes_and_nested_shells` | No dedicated pinned test. Covers the rules in `shell_outside_actions` |
| `every_catalogued_read_is_a_known_leaf` | `every_hub_read_path_is_a_leaf_command_path`, extended to all 1,073 paths |
| `summaries_name_a_file_or_program_only` | `a_tool_summary_names_the_file_or_program_but_never_the_arguments`, plus clipping |
| `compound_commands_name_the_work` | `a_compound_command_names_the_work_and_never_the_arguments` |
| `setup_is_skipped_without_showing_its_arguments` | `a_setup_run_before_the_work_is_skipped_and_its_arguments_never_show` |
| `private_words_stay_hidden_behind_shell_syntax` | `no_line_shows_its_private_words_whatever_it_quotes_redirects_or_tests`, `a_shell_comment_is_in_no_run`, `a_heredoc_substitution_or_redirection_never_shows_its_arguments` |
| `nested_syntax_cannot_turn_an_argument_into_a_program` | No pinned equivalent. See the differences below |
| `teamwork_paths_stop_before_the_first_argument` | `a_hub_summary_stops_at_the_first_word_that_does_not_continue_a_command_path`, `page_link_hub_paths_are_write_commands` |
| `heredocs_redirections_and_wrappers_are_read_as_written` | `a_hub_line_inside_a_heredoc_body_is_text` |
| `providers_publish_the_same_labels_without_arguments` | No pinned equivalent. Checks Claude and Codex tool events |

## Deliberate differences

Reading the pinned source suggests these cases behave differently there. The pinned code was not run to confirm them.

- Separators inside `$'...'`, `${...}`, nested quotes in a substitution and array assignments do not start a new run. The pin appears to show the following private word as a program in some of these.
- `awk` is refused when a redirection precedes its script. The pin appears to check the redirection in place of the script.
- Abbreviated long options such as `sort --out=f` are refused. The pin matches only the full prefix for most programs.
- An expansion after a comment containing an apostrophe is still detected.
- `env NAME=value` with nothing after it is labelled `env`. The pin appears to give an empty label.
- A script wrapped in several shells is searched for outside actions at every level. Words on separate lines are not joined into a `gh api` merge.
- Attached operators end a word, so `tico task list>/dev/null` is recognized as a read. `rg --pretty` is also accepted, since it is not an abbreviation of `--pre`.

The earlier local labels for `mail` or `mailx` as a program and for `stripe charges` were removed because the pin has no such rules. Those commands are still never read-only.

## Limits

- A label is advisory. It does not authorize a command or prove what a shell will do.
- As at the pin, assignments such as `PATH=` or `GIT_EXTERNAL_DIFF=` do not disqualify a read, and neither do shell functions, aliases or configuration files that change what a listed program runs. `date` with a positional value is also accepted.
- A secret typed where a program name belongs is shown if it looks like a plain name of at most 40 characters. Paths in file summaries are shown up to 120 characters.
- The lexer covers the syntax above, not the whole shell grammar. An unbalanced `case` pattern inside `$(...)` can end the substitution early.
- Codex file changes and Claude's file tools build their own summaries in the provider modules, outside this assignment. They do not yet use `tool_summary` or its ellipsis when clipping.
- These tests cover labels only. Lease recovery that acts on them is outside this change.
