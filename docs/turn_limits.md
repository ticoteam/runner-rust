# Turn limits on a simulated cloud machine

Assignment 162 compares the pinned [turn limits](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/turn_limits.rs), their use in [the drive loop](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/drive.rs#L476-L515) and the [cloud machine guide](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/docs/cloud-machines.md) with this rewrite.

The [new module](../src/turn/limits.rs) plans limits, names scopes and explains a recorded memory kill. It enforces nothing. It never reads this computer's cgroups, processes, memory or environment and never contacts systemd. Status: written but not compiled or run at handoff.

## Fixture

Without `integrations.turn_limits` nothing changes. This fragment describes a 16 GiB machine:

```json
{
  "integrations": {
    "turn_limits": {
      "linux": true, "cloud": true, "systemd": true,
      "runner_unit": "tico-bot.service",
      "process": "0::/user.slice/fixture/app.slice/tico-bot.service\n",
      "work_slice": "/user.slice/fixture/tico.slice/tico-work.slice",
      "ram": 17179869184, "cores": 8, "first_process": 4100
    }
  }
}
```

`switch`, `memory_max` and `cpu_quota` stand for `TICO_TURN_LIMITS`, `TICO_TURN_MEMORY_MAX` and `TICO_TURN_CPU_QUOTA`. A missing field is a missing fact. An unknown field is an error.

Kernel readings are ordinary files in `turn-limits`, beside the temporary configuration. `cgroup/<path>/` holds control files such as `memory.max` and `memory.events`. `failed/<unit>` holds the result of a finished scope. Links, parent references and files over 64 KiB are refused.

## Behavior

- **Limits.** A turn gets 60% of memory with a 4 GiB floor, but at most 90%, and 75% of the cores. An unreadable override turns limits off and reports `turn_limits_unavailable`. Turns still run.
- **Shared slice.** Turns and jobs share 90% of memory less Docker's slice. The slice counts only if its own files show finite memory, finite processes and no swap. Otherwise turns keep their individual limits.
- **Jobs.** A job placed for its limits is refused with exit code 125 unless it is directly inside its scope in a bounded slice. An optional job continues unlimited.
- **Memory kills.** Before a failure is reported, the runner checks this attempt's scopes and the launch scope of a reused process. A kill replaces the provider's error with the memory explanation and adds a `turn_memory_limit` diagnostic. It clears quota, sign-in and retry details, so it cannot trigger a fallback or an account hold. The failure kind is sent only if the hub advertises `turn_memory_limit` along with `run_failure`.

## Tests

All cases are in [turn_limits.rs](../tests/turn_limits.rs). Outcomes are pending.

| Rewrite test | Pinned test |
| --- | --- |
| `default_limits_leave_room_for_the_runner` | `a_turn_gets_most_of_the_machine_but_never_all_of_it` |
| `overrides_change_one_limit_and_bad_values_disable_all` | `ops_override_the_limits_and_a_bad_value_says_so` |
| `scope_names_contain_only_the_attempt_and_process` | `the_scope_is_named_for_the_attempt_and_the_harness_pid` |
| `a_reused_process_is_owned_by_its_launch_scope` | `a_reused_process_is_looked_up_by_the_scope_it_was_started_in` |
| `the_scope_request_carries_limits_and_the_runner_binding` | `the_scope_asks_systemd_for_the_limits_bound_to_the_runner` |
| `wrapped_arguments_round_trip_and_malformed_ones_are_refused` | `the_wrapper_runs_the_harness_after_its_own_arguments` (encoding only) |
| `a_required_job_starts_only_inside_a_bounded_work_slice` | `v2_job_verifies_parent_slice_and_fails_closed` (decision only) |
| `a_memory_kill_is_read_from_live_and_finished_scopes` | `a_kill_at_the_limit_is_read_from_the_cgroup` |
| `only_a_capable_cloud_machine_is_limited` | `nowhere_but_a_linux_cloud_machine_is_limited` |
| `managed_reuse_blames_only_the_launch_scope` | `a_threads_next_turn_goes_on_in_the_process_kept_for_it_holding_no_token_between` (scope assertion only, with Codex instead of Antigravity) |
| `docker_and_turns_together_leave_the_system_its_share` | No direct counterpart in the pinned module's tests |
| `links_cannot_redirect_a_reading` | None, a fixture safety check |
| `managed_failure_reports_its_recorded_memory_kill` | No direct counterpart found, covers the drive loop |
| `managed_memory_kill_is_not_a_quota_fallback` | No direct counterpart found, covers the drive loop |

The managed cases run the real runner command and its synthetic Codex child against a loopback hub.

## Integration

The engine opens the configured fixture and negotiates turn_memory_limit on desired refresh. Each new worker takes a scope at launch, including replacements. A reused worker keeps its first scope. The worker checks a parent failure against that scope before writing a diagnostic or updating quota state.

## Decisions

- The scope belongs to the `Worker`, so parking a process keeps its original scope name without a separate lookup.
- Scope names use synthetic process numbers counted from `first_process`, never a real PID.
- Nothing is added to the provider's environment. The reference passes `TICO_TURN_SCOPE` to a wrapper, which removes it.
- Failed-scope records are always consumed, even when a live scope already shows the kill. Records from an earlier runner are discarded at startup.
- Malformed wrapper arguments are refused. The reference runs the turn unlimited if only the memory number is unreadable.
- Overrides too large for 64 bits and unit names with a nonnumeric process part are refused.
- No SQLite value is read or bound here, so the integer conversion rule does not apply.

## Limitations

- Real enforcement, controller delegation, scope creation, moving a process into its scope, the startup probe, `oom_score_adj` and stopping the whole scope are unproved. So is the job wrapper's execution.
- `start_job`, `job_killed`, `work_bytes` and `docker_bytes` are not connected to [jobs](jobs.md), which keeps its own [compute fixture](compute_offer.md).
- Only a `turn_failed` event is explained. A provider that dies while opening its session or during compaction keeps the existing generic error.
- Attempt IDs that differ only in punctuation, or only after 40 letters and digits, share a scope stem. The reference has the same ambiguity.
- Managed evidence covers Codex only.

## Work record

One contributor started at about 18:15 UTC on 2026-12-28 and wrote the source and tests by 18:21 UTC. There were no nested agents and no local builds, tests, lint or formatting. First compile, hosted results, retries, model time, tokens and cost are unknown. The coordinator can run `cargo test --locked --test turn_limits` on a standard public GitHub-hosted runner.
