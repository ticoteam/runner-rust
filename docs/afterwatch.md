# Reports for commands that outlive a Claude turn

Assignment 171. When a Claude turn ends on its wait, `Watch` stores the shells it left running and sends the hub one report after they have all ended. Hosted verification pending at integration. `Watch` never inspects, signals or opens anything named in a record. The driver owns every process and reports each exit.

## Tests

All rewrite tests are in [tests/afterwatch.rs](../tests/afterwatch.rs). They use a loopback hub and typed records. No test starts a process. The pinned tests are in [`runner-rs/src/afterwatch.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/afterwatch.rs). All rows await hosted CI.

| Rewrite test | Exact pinned test | Scope |
| --- | --- | --- |
| `one_masked_report_follows_the_last_command` | `without_a_restart_the_output_is_sent_scrubbed` | Adds two commands ending out of order, a repeated result, the CI watch and the idempotency key. |
| `a_restart_reports_unfinished_commands_as_interrupted_without_output` | `after_a_restart_a_turn_that_held_secrets_gets_one_wake_with_its_output_withheld` | Differs by design. The exit code is unknown here because the new runner no longer owns the process. |
| `only_a_signal_after_the_limit_counts_as_stopped_by_it` | `the_run_limit_ends_a_kept_commands_whole_workload_and_nothing_else` | Partial. Checks the reported `killed` flag only. Stopping the process tree is the driver's part. |
| `the_next_prompt_names_only_masked_commands_that_still_run` | `a_restored_legacy_watch_names_no_raw_description_in_the_next_turns_prompt` | Partial. Checks the prompt note and masking. There is no import of the pinned runner's file. |
| `an_unsent_report_is_repeated_exactly_even_after_a_restart` | No direct test | Statuses 503 and 429, then a restart. |
| `a_refused_report_is_dropped_and_the_next_turn_is_still_sent` | No direct test | Status 422. The output is removed from the store. |
| `a_record_never_leads_to_its_process_file_or_command` | No direct test | The record names the test's own process and a real file. |
| `invalid_records_watch_nothing_and_reports_fit_the_hub` | No direct test | Limits come from `BackgroundCommand` and `BackgroundDone` in `backend/models.py`. |

Two pinned tests in that file have no counterpart:

- `a_turn_stored_before_secrets_were_recorded_says_nothing_it_cannot_scrub` covers the older file format. A fresh development install has no such file.
- `a_late_reply_goes_to_its_attempts_wake_scrubbed_and_says_whether_the_bot_woke` covers Antigravity's `late-reply` report, which is outside this assignment and remains a gap.

## API

`runner_rust::turn::afterwatch`

```rust
pub const COMMANDS: usize = 20;

#[derive(Clone)]
pub struct Watch;

impl Watch {
    pub fn open(root: &Path, hub: Hub) -> Result<Self>;
    pub fn busy(&self) -> bool;
    pub fn keep(&self, attempt: &Value, thread: &str, record: Value, until: tokio::time::Instant) -> Result<()>;
    pub fn finished(&self, id: &str, task_id: &str, exit_code: i32, output: &str) -> Result<()>;
    pub fn note(&self, bot: &str, thread: &str) -> Result<Option<String>>;
    pub async fn tick(&self) -> Result<()>;
}
```

- `open` marks commands left by an earlier runner as interrupted. A second `open` on the same root fails while any clone of the first exists.
- `busy` is true while a command runs or a report waits for the hub. It is also true if the store cannot be read.
- `keep` saves all shells in the record or none. It returns an error for more than 20 shells, a missing or repeated task ID, or an attempt already watched. An empty record does nothing.
- `finished` keeps the first result for each command. An unknown turn or task is an error, including one whose report was already delivered.
- `note` is an addition to the requested API. It gives the next turn's prompt a line naming the commands that still run, as the pin's `still_running` does.
- `tick` sends `POST attempts/{id}/background-done` with the key `background-done:{id}`. Network failures, 429 and 5xx leave the report for the next call and return `Ok`. Any other refusal drops it. Storage errors and unreadable success replies return an error, and the report stays saved.

## Decisions

1. The store is `afterwatch.sqlite` in the runner's state directory, with owner-only access on Unix. SQLite overwrites deleted content. An `afterwatch.lock` file prevents a second owner.
2. Only the task ID, description, CI watch, exit code and last 2,000 characters of output are stored for each command. Process numbers, paths and command text are never stored.
3. Values in the attempt's `config.env` are masked before anything is saved. They stay in memory, so a restart loses them.
4. Saved output is already masked, so a command that ended before a restart keeps its output. The pin withholds that too. Keeping it means a retry after a restart sends the same body under the same key.
5. The hub's report has no interrupted field. An interrupted command has a null exit code, `killed: false` and a fixed message in place of its output.
6. `killed` is true when a command ended by a signal at or after `until`. An exit code outside -255 to 255 becomes null, because the hub would refuse the whole report.
7. A refused turn leaves only its attempt ID and HTTP status in the store.

## Managed integration

The runner opens Watch after locking its state. It owns a separate fixed synthetic child, releases it on settlement and polls for completed reports. Real provider-launched shell groups remain unproved.

## Limitations

- Shell survival, process cleanup and the managed path are unproved here.
- The pin keeps watching a live shell after a restart and can report its real exit code. This version cannot.
- The hub introduces every report by saying the commands did finish. For an interrupted command, only its own line corrects that.
- Only known `config.env` values are masked. Other private text in a command's output is sent as it is, which matches the pin.
- Refusals are not in the flight recorder, whose schema has no entry for them.

## Work record

One delegated agent, with no nested agents. Work was in progress at 18:43:55 UTC on 2026-12-28, and the code and tests were written by 18:46:51 UTC. No local build, test, lint or formatting ran. First compile, model time, waits, token and cache use, and cost are unknown.
