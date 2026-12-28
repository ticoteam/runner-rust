# Processes a turn leaves running

Assignment 179. `Sweep` decides which processes an ended turn left behind, which of them stay, and what the turn's diagnostic says about the ones that were stopped. It works only on typed snapshots. It never inspects or signals a process. Hosted verification is pending, and the module is not connected to the managed driver yet.

## Tests

All rewrite tests are in [tests/turn_sweep.rs](../tests/turn_sweep.rs) and use invented process tables. The pinned tests are in [`runner-rs/src/turn_sweep.rs`](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/turn_sweep.rs). Most of them use real processes. A row marked partial covers the decision, not the scan or the signal. All rows await hosted CI.

| Rewrite test | Exact pinned test | Scope |
| --- | --- | --- |
| `only_the_turns_own_processes_are_left_over` | `a_turns_leftovers_go_and_the_harness_its_tool_server_and_other_turns_stay` | Partial. Adds resource scopes, unreaped processes and another turn's mark inside this turn's group. |
| `processes_seen_during_the_turn_are_known_after_the_harness_is_reaped` | `codex_sweeps_and_reports_leftovers_after_reaping_its_app_server` | Partial. Covers a new group, a new session and a later child. No Codex server runs. |
| `a_replacement_harness_is_not_part_of_the_crashed_ones_sweep` | `a_crashed_codex_server_is_swept_before_its_replacement_starts` | Partial. Checks ownership only. Sweeping before the replacement starts is the driver's part. |
| `an_exited_leader_still_identifies_its_session_until_it_is_reaped` | `a_protected_orphan_is_swept_from_the_session_recorded_at_launch` | Partial. The pinned test runs on macOS only. |
| `a_mark_alone_identifies_a_job_whose_parents_were_never_seen` | `a_marked_job_is_swept_after_its_unsampled_shell_exits` | Partial. The pinned test runs on macOS only. |
| `a_failed_mark_read_keeps_known_jobs_and_marks_the_report_incomplete` | `a_mark_scan_timeout_preserves_the_job_for_sigkill` | Partial. Adds the exact diagnostic. No signal is sent. |
| `a_kept_tree_stays_whole_while_the_rest_of_its_group_goes` | `a_kept_tree_stays_whole` | Partial. Adds a parent cycle. |
| `a_reused_leader_number_retires_the_group_for_good` | `a_group_whose_leaders_pid_went_to_another_process_is_left_alone` | Partial. Adds the case where the new leader exits as well. |
| `a_reused_process_number_is_neither_stopped_nor_spared` | `a_reused_pid_is_not_signaled` | Partial. The check at the moment of signaling is the driver's part. |
| `reports_count_and_shorten_commands_and_logs_name_programs` | `the_report_counts_and_cuts_commands_and_the_log_names_programs_only` | Adds the five-command limit, ties and empty commands. |
| `secrets_are_masked_before_a_command_is_shortened` | `the_diagnostic_masks_known_and_shaped_secrets_across_the_display_limit` | Adds more credential shapes and control characters. |
| `a_shared_group_never_claims_the_runner_or_its_neighbours` | No direct test | Also covers invalid snapshots. |
| `a_process_that_survived_is_not_counted` | No direct test | An unreaped process counts as stopped. |
| `nothing_left_over_reports_nothing` | No direct test | |

Two pinned tests have no counterpart and remain gaps:

- `a_stopped_mark_reader_times_out_and_is_reaped` covers the helper process that reads marks. There is no such helper here.
- `docker_codex_sweeps_the_bot_uid_without_supervisor_environ_access` is ignored by default in the pin and needs its disposable container and separate user accounts.

## API

`runner_rust::turn::sweep`

```rust
pub struct Identity { pub pid: u32, pub start: u64 }
pub struct Process {
    pub id: Identity, pub parent: u32, pub group: u32, pub session: Option<u32>,
    pub zombie: bool, pub mark: Option<String>, pub scoped: bool,
}
pub enum MarkFailure { NotStarted, Unreadable, TimedOut }
pub struct Turn {
    pub mark: String, pub leaders: Vec<Identity>,
    pub keep: Vec<Identity>, pub keep_trees: Vec<Identity>,
}
pub struct Report { pub diagnostic: Value, pub programs: String }

impl Snapshot {
    pub fn new(runner: Identity, processes: impl IntoIterator<Item = Process>) -> Result<Self>;
    pub fn without_marks(self, why: MarkFailure) -> Self;
}
impl Sweep {
    pub fn new(turn: Turn, redactor: Redactor) -> Result<Self>;
    pub fn observe(&mut self, view: &Snapshot);
    pub fn leftovers(&mut self, view: &Snapshot) -> Vec<Identity>;
    pub fn signaled(&mut self, id: Identity, command: &str) -> Result<()>;
    pub fn finish(self, view: &Snapshot) -> Option<Report>;
}
```

The driver calls `leftovers`, signals each result, and calls `signaled` for each signal that was delivered. It repeats this with new snapshots while it escalates, then calls `finish` with a last snapshot. The pin waits 1 second after SIGTERM, then makes up to 10 SIGKILL passes.

## Decisions

1. **Ownership.** A mark that could be read decides first, so another turn's mark protects a process even inside this turn's group. Without a mark, a process belongs to the turn through its scope, group, session or a known parent.
2. **Identity.** Every process is a number plus a start time. The pin uses bare numbers for groups and kept processes. Here a reused number neither spares nor claims a process.
3. **Retired groups.** Once another process holds a leader's number, that group is dropped for the rest of the sweep.
4. **Shared groups.** The runner's own group and session, and numbers 0 and 1, never establish ownership. The pin excludes only the runner's own process. A snapshot without the runner's row is an error.
5. **Kept processes.** `keep` spares one process and `keep_trees` spares everything below it. Both outweigh a mark.
6. **Leaders.** A running leader that is not in `keep` or `keep_trees` is itself left over. A driver that parks its harness must name it.
7. **Failed mark reads.** Marks read earlier still count, and the report ends with "Process cleanup incomplete" and the reason. The reasons use the pin's wording.
8. **Masking.** The full command is masked before it is shortened, and only the masked start is stored. Beyond the pin's shapes, this also masks `--token value`, `secret`, `api-key` and `credential` pairs, `sk-` keys and AWS access key IDs. Control characters become spaces.
9. **Reports.** The payload matches the pin: `text` plus `leftover_processes` with `count` and up to five `top` commands of at most 80 characters. Counts are Rust sizes and go straight to JSON. Nothing here reads or writes SQLite. A caller that stores a count must use `i64::try_from`, and `usize::try_from` when reading it back.

## Managed integration

The managed driver holds handles for two kinds of process: the provider fixture, which leads its own group on Linux, and the fake background command, which stays in the runner's group. `Fixture` already stops its whole group before the leader is reaped, so the sweep must not signal that group a second time.

The first connection should therefore cover only the background command. If a turn ends without handing that command to `Shells::keep`, the driver currently drops the handle, which kills it without a report. The driver can build a snapshot from its own handles, stop the command through the handle and append the resulting diagnostic. This needs no process table.

## Limitations

- No test here proves that a real process was found, stopped or spared.
- Sweeping what a provider starts itself needs a real process table, marks in the child environment and signals tied to an identity. None of those exist here.
- A process that leaves its group, session and parents between two snapshots, with no mark or scope, is missed. So is a job under a kept shell if its parent exits, unless something else names it. In that second case it is stopped, as in the pin.
- If a leader's number was reused and freed again between two snapshots, the old group cannot be told from the new one.
- Masking by shape can hide harmless text, and private text without a known shape is reported as it is.

## Work record

One delegated agent, with no nested agents. The pinned source was read by 18:59:57 UTC on 2026-12-28, and the code and tests were written by 19:03:08 UTC. No local build, test, lint or formatting ran. First compile, model time, waits, token and cache use, and cost are unknown.
