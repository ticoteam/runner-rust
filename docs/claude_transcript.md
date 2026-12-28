# Claude transcript check for kept processes

Assignment 191 was worked on on 2026-12-28. The first recorded time is 19:41 UTC, after the reading and the first source edits. The start was not recorded. One delegated agent worked on it without further delegation. No local build, test, lint or format command ran. Every case below awaits standard GitHub-hosted CI. The managed cases also await the hooks below. First compile, first passing run, model time, tokens and cost are unknown.

The reference is `runner-rs/src/hosts/claude.rs` at [c4cf6bd113](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/claude.rs#L574-L604).

## Decisions

1. A kept Claude is replaced if its session's transcript has a message from someone else after the newest message the process emitted. This happens when a person runs `claude --resume` in a terminal.
2. The process's own messages are the main session's `user` and `assistant` frames that have a UUID. Frames that the echo rule drops count too. The list lasts as long as the process.
3. Subagent rows, injected context, compaction summaries and rows without a UUID do not count as someone else's. Neither do the rows a stop leaves, including the refused tool calls before a stopped tool.
4. A transcript that is missing, unreadable or empty counts as changed. So does one with none of the process's messages in its last 32 MiB. The first read covers 2 MiB, and the wider one runs only when needed.
5. A line cut by the start of the read is skipped, as is a last line without a newline.
6. A process that emitted no message with a UUID is not checked.
7. The check runs before a process is kept and again before it is reused. A changed session is resumed by a new process under the same thread ID.

The rewrite reads lines from newest to oldest and stops at the first message of its own. The pin collects every line first. The result is the same. The check owns its data, so the driver can read the file on a blocking thread.

## File access

The pin follows links and takes the first matching file. The rewrite is stricter below the process's HOME, which the runner chooses:

- `.claude`, `projects`, the project folder and the transcript are each opened relative to the folder above, with `O_NOFOLLOW`. A link at `.claude`, `projects` or the transcript counts as changed. A linked project folder is skipped, so a transcript reachable only through it is not found.
- The transcript must be a regular file with one hard link. The checked file stays open for both reads, so a later swap has no effect.
- Two project folders with a file for the same session count as changed.
- At most 4,096 entries in `projects` are examined. More count as changed. Only one level is listed, and no other file is opened.
- A session name that is not a plain file name counts as changed.
- On systems other than Unix there is no equivalent open, so every process with a message to compare is replaced.

The echo rules, usage accounting and strict replay adapter output are unchanged. The per-process state in `claude.rs` now holds the UUID list beside the spend reading.

## Required hooks

These files belong to other assignments and have not been changed here. Until the first two hooks are applied, the runner does not use the check. The third must land with them. Without it the synthetic child has no transcript, so every kept synthetic Claude would be replaced.

### `src/turn.rs`: the check

Add to `impl Worker`:

```rust
/// Whether someone else may have gone on in this process's session.
fn transcript_missed(
    &self,
    home: &std::path::Path,
) -> impl Future<Output = bool> + Send + use<> {
    let check = self.adapter.claude_transcript(home);
    async move {
        match check {
            Some(check) => tokio::task::spawn_blocking(move || check.missed())
                .await
                .unwrap_or(true),
            None => false,
        }
    }
}
```

### `src/turn.rs`: reuse and keep

Insert after the `let mut warm = ...;` statement and before `let mut reused = false;`:

```rust
if let Some(previous) = &mut warm
    && previous.transcript_missed(&paths.home).await
{
    // The old writer must be gone before the session is opened again.
    if previous.child.try_wait()?.is_none() {
        previous.child.kill().await?;
    }
    warm = None;
}
```

In the condition that sets `parked`, add this after `worker.child.try_wait()?.is_none()`:

```rust
&& !worker.transcript_missed(&paths.home).await
```

Do not call the check from `KeptSession::alive`. That runs under the keeper mutex and on each heartbeat, and the check can read 34 MiB.

### `src/synthetic.rs`: a transcript for the child

Add this function, and update the module comment to say that the Claude child appends its own synthetic transcript:

```rust
/// Record a prompt as Claude does. A kept process is checked against this.
fn transcribe(session: &str, frame: &Value) -> Result<()> {
    let home = std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("missing HOME"))?;
    let folder = std::path::Path::new(&home).join(".claude/projects/synthetic");
    std::fs::create_dir_all(&folder)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join(format!("{session}.jsonl")))?;
    writeln!(file, "{frame}")?;
    Ok(())
}
```

Call it in the `("claude" | "claude-code", "user")` arm, immediately before each of the three prompt echoes:

| Echo | Call |
| --- | --- |
| `send(echo)?;` in the `claude-echo` case | `transcribe(&thread, &echo)?;` |
| `send(frame.clone())?;` in the `claude-missing-session` case | `transcribe(&thread, &frame)?;` |
| `send(frame.clone())?;` on the default path | `transcribe(&thread, &frame)?;` |

## Tests

| Rewrite test | Pinned test |
| --- | --- |
| `only_a_message_after_the_processs_own_shows_someone_went_on` | `only_messages_after_the_processs_own_that_are_not_stops_mean_someone_else_went_on` |
| `rows_a_stop_leaves_do_not_show_that_someone_went_on` | `only_messages_after_the_processs_own_that_are_not_stops_mean_someone_else_went_on` |
| `a_managed_claude_goes_on_after_a_stop_row` | `only_messages_after_the_processs_own_that_are_not_stops_mean_someone_else_went_on` |
| `a_managed_claude_resumed_elsewhere_is_replaced` | `a_kept_claude_whose_session_was_resumed_elsewhere_is_replaced` |
| `a_transcript_that_cannot_be_checked_counts_as_changed` | `a_kept_claude_whose_transcript_cannot_be_checked_is_replaced` |
| `a_managed_claude_whose_transcript_cannot_be_checked_is_replaced` | `a_kept_claude_whose_transcript_cannot_be_checked_is_replaced` |
| `a_tail_skips_a_cut_first_line_and_an_unfinished_last_line` | `a_transcript_tail_drops_the_line_it_starts_in_and_the_one_still_written` |
| `a_partial_last_line_counts_only_once_it_is_complete` | `a_transcript_tail_drops_the_line_it_starts_in_and_the_one_still_written` |
| `a_wider_read_looks_past_a_long_tail_but_has_a_limit` | No direct test. Covers the two read sizes in the pinned `missed_transcript`. |
| `only_main_messages_with_an_id_are_compared` | No direct test. Covers what the pinned reader records. |
| `a_session_name_cannot_lead_to_another_file` | None. The pin has no such check. |
| `a_transcript_reached_through_a_link_or_an_alias_counts_as_changed` | None. The pin has no such check. |
| `a_socket_in_place_of_a_transcript_counts_as_changed` | No direct test. Covers the regular file check in the pinned `transcript_in`. |

`a_tail_skips_a_cut_first_line_and_an_unfinished_last_line` is a unit test in [transcript.rs](../src/providers/claude/transcript.rs). The others are in [tests/claude_transcript.rs](../tests/claude_transcript.rs). The managed cases edit the file as the hub hands out the next message. Their hub listens on a port chosen by the system, and the runner gets that address.

## Limitations

- A message that is still being written when the check runs is not seen. The pin has the same gap, and nothing locks the session between the check and the next prompt.
- A session that Claude has stored under two project folders gets a new process on every turn. The pin could keep one.
- The 4,096 entry limit is not tested.
- The runner does not report why a process was not reused. It always gives `not_reused`, where the pin gives `none_kept` on the turn and logs `missed_transcript`.
- The managed cases infer replacement from the child's prompt count and the `warm` field. They do not check that the old process ID has gone.
- A file that exists but refuses to open is not tested. A missing file, a folder in its place and invalid contents are.
- When a cold start resumes a stopped session, the pin can start before the stop rows with `--resume-session-at`. That is a separate decision and is not implemented here. The pinned test is `a_stop_is_trimmed_only_back_to_a_finished_answer`.
- The synthetic rows follow the pinned tests. They do not show what an installed Claude Code version writes.
