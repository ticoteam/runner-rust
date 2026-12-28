# Synthetic operator commands

The command surface in `src/main.rs` and `src/diagnostics.rs` targets the public [runner at c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src). Testing uses the compiled runner as a child process, a private temporary directory and an ephemeral loopback hub. Commands that use a registration require an explicit `--config`, `synthetic: true` and a loopback HTTP origin with a port above 1023. The runner never searches the operator's home. `enroll` always refuses before opening a code file or submitting a request.

## Fixture settings

A test may set these optional properties inside the configuration's `integrations` object.

```json
{
  "runner_id": "test-runner",
  "repository_status": {
    "team/repo": {"state": "ready", "size_mb": 4}
  },
  "git_helper": {
    "synthetic": true,
    "repositories": ["team/repo", "team/second"],
    "default_repo": "team/repo",
    "bot": "worker"
  }
}
```

The default runner id is `synthetic-runner`. The role of `repository_status` is to supply saved clone metadata without running Git. The hub's repository list determines which names appear. Unseen valid names start in `cloning`. See [synthetic account settings](accounts.md) for runtime availability, profile selection and sign-in state.

The optional helper accepts a bounded Git query on standard input. An allowed HTTPS request for the host label `github.test` or `github.com` yields the constant `synthetic-placeholder`. Neither label is contacted. A different host or protocol gives no answer. Unknown repositories, bot mismatches and socket arguments other than the literal `synthetic` yield `quit=true`. An omitted action behaves like `get`. With no configuration the helper stays silent. A supplied configuration must carry both synthetic markers. `store` and `erase` exit before reading input or opening a configuration. There is no credential transport, socket server, cache, renewal or persistence.

The Unix shim test sets the executable's argument zero to `gh`. It passes `--config` first, followed by simulated command arguments. The shim checks explicit repository flags, API routes, repository URLs and positional repository names. Its fallback is the fixture's `default_repo`. It reports the selected repository as JSON. It never looks up an executable, inspects a Git checkout, reads account environment variables or runs a GitHub command.

## Behavior and evidence

These tests live in `tests/commands.rs`. Their execution status is pending the coordinator's revision-specific GitHub Actions results. The existing `operator_commands_only_use_synthetic_state` in `tests/runner.rs` also exercises the JSON interfaces. A green result on an individual test covers only its listed behavior.

| Reference surface | Behavior under test | Executable test |
| --- | --- | --- |
| `main.rs`, `commands.rs` | Protocol version 0.5.4, development release, build label, missing config and disabled enrollment | `metadata_and_enrollment_refusal_require_no_registration` |
| `profiles.rs`, `main.rs` | First profile remains default. List reports virtual relative paths. Only the unshared default can mark one of four simulated providers signed in. Invalid names fail. Re-adding an existing name updates the profile mode. | `profiles_are_virtual_and_only_the_default_can_login` |
| `commands.rs`, `readiness.rs`, `runner.rs`, `repositories.rs`, `screen.rs` | Status returns identity, assignments and eligible bots. Doctor excludes archived rows, keeps the latest remaining row per bot, reports runtime and screen readiness, refuses unsupported harnesses, filters invalid repositories and exits 1 for an unready bot. | `doctor_and_status_inspect_without_preparing_a_checkout` |
| `commands.rs` | Adoption requires an explicit scope. It takes the union of team and repeated bot flags, skips current assignments, validates generations and posts each selected generation. No matches give exit 2. Default output is text. `--json` reports the assigned names. | `adoption_requires_scope_merges_selectors_and_fences_each_assignment` |
| `commands.rs`, `main.rs` | Explicit hub refusals return 1 without disclosing the response detail. | `hub_refusals_are_failures_without_echoing_hub_details` |
| `flight.rs` | Text summary reads the current file plus rotations 1 through 4. Fractional durations, bare seconds, RFC 3339 timestamps, ordered phase gaps, refresh and start-place annotations, heartbeat failures, slow Git calls and process samples are supported. `--json` returns selected fields sorted by duration. Unknown records and malformed lines are skipped. Symlinks and files over 16 MiB are refused. | `flight_combines_rotations_timing_marks_and_bounded_windows` |
| `gitcred.rs` | Allowlisted fake lookup, host filtering, failure response, missing marker, duplicate fields and persistence-free store and erase | `git_helper_only_answers_synthetic_get_and_never_persists` |
| `gitcred.rs` | Unix command-name routing, explicit flags, positional and URL forms, option arguments, fallback and refusal | `gh_name_selects_a_fixture_repository_without_executing_gh` |

## Remaining differences

The CLI never enrolls a machine, installs services, creates provider homes, copies operator Git configuration, signs in to real accounts or runs interactive login flows. The profile path is a display label. Screen status covers synthetic availability and the saved configuration. It skips host discovery, tool checks and environment overrides. Doctor uses temporary in-memory account selection, fixture repository data and a null credentials directory. It does not inspect live checkouts or external tools. Optional repository-list failures give an empty list. Malformed replies, simultaneous configuration edits, partial adoption after a later hub refusal and byte-for-byte error messages need more evidence.

Flight diagnostics read synthetic files only. The reader's tests inject phase, process, heartbeat and Git data directly. They do not establish complete writer instrumentation, background queue behavior, rotation, crash durability or process sampling. Text output omits machine-specific paths. `--build-id` uses the compile-time revision when supplied, with a development fallback. The reference source fingerprint, service launchers, privileged helpers and non-Unix shim behavior remain unverified. No production feature removal is proposed.

## Work record

One command-surface agent began reading the pinned source at approximately 11:38 UTC on 2026-12-28. The fixture helper and profile dispatch were drafted by 11:40 UTC, diagnostics by 11:42 UTC and eight child-process tests by 11:44 UTC. The coordinator handles compilation and hosted verification. The agent ran no local build, test, lint, benchmark or workflow. Elapsed work overlaps the other agents. Model time, cache reads and writes, uncached tokens, output tokens and cost are unknown for this agent.
